use crate::{command, repository::git, run};
use anyhow::{Result, ensure};
use regex::Regex;
use semver::Version;
use std::{fs, path::Path};

const FILES: [&str; 5] = [
    "installer/release.json",
    "Cargo.toml",
    "desktop/Cargo.toml",
    "Cargo.lock",
    "desktop/Cargo.lock",
];

pub fn version(text: &str) -> Result<Version> {
    let version = Version::parse(text)?;
    ensure!(
        version.pre.is_empty()
            && version.build.is_empty()
            && [version.major, version.minor, version.patch]
                .iter()
                .all(|n| *n <= 65535),
        "Use a numeric x.y.z version supported by NSIS"
    );
    Ok(version)
}

fn current(root: &Path) -> Result<String> {
    let config: serde_json::Value = serde_json::from_slice(&fs::read(root.join(FILES[0]))?)?;
    Ok(version(config["version"].as_str().unwrap_or_default())?.to_string())
}

fn rewrite(file: &str, original: &str, from: &str, to: &str) -> Result<String> {
    let pattern = match file {
        "installer/release.json" => r#"(?m)^([ \t]*"version"\s*:\s*")([^"]+)""#,
        "Cargo.toml" | "desktop/Cargo.toml" => r#"(?m)^(version = ")([^"]+)""#,
        _ => r#"(?m)^(\[\[package\]\]\r?\nname = "ltac(?:-desktop)?"\r?\nversion = ")([^"]+)""#,
    };
    let pattern = Regex::new(pattern)?;
    let mut count = 0;
    for m in pattern.captures_iter(original) {
        ensure!(&m[2] == from, "Unexpected version in {file}");
        count += 1;
    }
    let expected = if file == "desktop/Cargo.lock" { 2 } else { 1 };
    ensure!(
        count == expected,
        "Expected {expected} LTAC version entries in {file}"
    );
    Ok(pattern
        .replace_all(original, |m: &regex::Captures| format!("{}{to}\"", &m[1]))
        .into_owned())
}

pub fn check_versions(root: &Path, expected: &str) -> Result<()> {
    version(expected)?;
    for path in FILES {
        rewrite(
            path,
            &fs::read_to_string(root.join(path))?,
            expected,
            expected,
        )?;
    }
    Ok(())
}

pub fn publish(root: &Path, text: &str, verify: impl FnOnce() -> Result<()>) -> Result<()> {
    let next = version(text.strip_prefix('v').unwrap_or(text))?;
    let old = current(root)?;
    ensure!(next > version(&old)?, "Choose a newer version");
    let tag = format!("v{next}");
    let git_run = |args: &[&str]| run(command("git").current_dir(root).args(args));
    ensure!(
        git(root, &["branch", "--show-current"])?.trim() == "main",
        "Release from main"
    );
    ensure!(
        git(root, &["status", "--porcelain"])?.is_empty(),
        "Commit changes before releasing"
    );
    git_run(&["fetch", "origin", "--tags"])?;
    git_run(&["rebase", "origin/main"])?;
    ensure!(
        git(root, &["tag", "--list", &tag])?.is_empty(),
        "Tag {tag} exists"
    );
    ensure!(
        current(root)? == old,
        "Remote version changed. Retry with the next version"
    );
    let mut edits = Vec::new();
    for path in FILES {
        let file = root.join(path);
        let original = fs::read_to_string(&file)?;
        let updated = rewrite(path, &original, &old, &next.to_string())?;
        edits.push((file, original, updated));
    }
    let validate = || {
        for (path, _, updated) in &edits {
            fs::write(path, updated)?;
        }
        verify()?;
        check_versions(root, &next.to_string())
    };
    if let Err(error) = validate() {
        for (path, original, _) in &edits {
            fs::write(path, original)?;
        }
        return Err(error);
    }
    run(command("git")
        .current_dir(root)
        .args(["add", "--"])
        .args(FILES))?;
    git_run(&["commit", "-m", &format!("release: LTAC {tag}")])?;
    git_run(&["tag", &tag])?;
    run(command("git")
        .current_dir(root)
        .env("LTAC_RELEASE_VERIFIED", "1")
        .args(["push", "--atomic", "origin", "main", &tag]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_validation_rolls_back_and_success_preserves_both_histories() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("work");
        fs::create_dir_all(root.join("desktop"))?;
        fs::create_dir_all(root.join("installer"))?;
        let local = |args: &[&str]| git(&root, args);
        local(&["init", "-b", "main"])?;
        local(&["config", "user.name", "Test"])?;
        local(&["config", "core.autocrlf", "false"])?;
        local(&["config", "user.email", "test@example.invalid"])?;
        local(&["config", "commit.gpgsign", "false"])?;
        local(&["config", "tag.gpgsign", "false"])?;
        local(&["init", "--bare", "../remote.git"])?;
        local(&["remote", "add", "origin", "../remote.git"])?;
        fs::write(root.join(FILES[0]), "{\n  \"version\": \"1.0.0\"\n}\n")?;
        for file in &FILES[1..=2] {
            fs::write(root.join(file), "version = \"1.0.0\"\n")?;
        }
        let package = |name: &str| format!("[[package]]\nname = \"{name}\"\nversion = \"1.0.0\"\n");
        let lock = package("ltac") + &package("other");
        fs::write(root.join(FILES[3]), &lock)?;
        fs::write(root.join(FILES[4]), lock + &package("ltac-desktop"))?;
        local(&["add", "."])?;
        local(&["commit", "-m", "initial"])?;
        local(&["push", "-u", "origin", "main"])?;
        let head = local(&["rev-parse", "HEAD"])?;
        let err = publish(&root, "1.0.1", || anyhow::bail!("validation failed")).unwrap_err();
        assert_eq!(err.to_string(), "validation failed");
        assert_eq!(head, local(&["rev-parse", "HEAD"])?);
        assert!(local(&["status", "--porcelain"])?.is_empty());
        assert!(local(&["tag", "--list"])?.is_empty());

        local(&["clone", "-b", "main", "../remote.git", "../other"])?;
        let other = temp.path().join("other");
        fs::write(other.join("update.json"), "legacy")?;
        git(&other, &["add", "."])?;
        git(
            &other,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "remote",
            ],
        )?;
        git(&other, &["push", "origin", "main"])?;
        fs::write(root.join("feature.txt"), "feature")?;
        local(&["add", "."])?;
        local(&["commit", "-m", "feature"])?;
        publish(&root, "v1.0.1", || Ok(()))?;
        check_versions(&root, "1.0.1")?;
        assert!(
            fs::read_to_string(root.join(FILES[4]))?
                .replace("\r\n", "\n")
                .contains(&package("other"))
        );
        assert_eq!(fs::read_to_string(root.join("update.json"))?, "legacy");
        assert_eq!(fs::read_to_string(root.join("feature.txt"))?, "feature");
        let refs = local(&["ls-remote", "origin", "refs/heads/main", "refs/tags/v1.0.1"])?;
        let head = local(&["rev-parse", "HEAD"])?;
        assert_eq!(refs.lines().count(), 2);
        assert!(refs.lines().all(|line| line.starts_with(head.trim())));
        assert!(local(&["status", "--porcelain"])?.is_empty());
        Ok(())
    }
}
