//! Scan the worktree, the actual staged blobs, or all reachable Git blobs.
//! Report paths and rule names only, never matched values.
use crate::command;
use anyhow::{Context, Result, ensure};
use regex::Regex;
use std::{
    collections::BTreeSet,
    fs,
    io::{BufRead, BufReader, Read, Seek, Write},
    path::Path,
    process::Stdio,
    sync::LazyLock,
};

static BLOCKED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)(^|/)(?:\.env(?:\..*)?|\.secrets|\.credentials|node_modules|target|web-dist|deliverables|releases|local|coverage|test-results|playwright-report|WebView2|\.idea|\.vscode)(?:/|$)|(^|/)(?:id_rsa|id_ed25519|config(?:\.[^/]*)?\.json|service-config\.json)$|\.(?:env(?:\..*)?|pem|key|p12|pfx|secret|secrets\.[^/]*|exe|dll|msi|zip|7z|sig|log|jsonl|tmp|bak|dmp|tsbuildinfo)$"
).unwrap()
});

static RULES: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
    ("private key", r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"),
    ("GitHub token", r"\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{50,})\b"),
    ("AWS access key", r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
    ("API token", r"\b(?:sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{32,}|xox[baprs]-[A-Za-z0-9-]{20,}|AIza[A-Za-z0-9_-]{35})\b"),
    ("credential in URL", r"https?://[^\s/@:]+:[^\s/@]+@"),
    ("minisign secret key", r"(?i)untrusted comment: minisign (?:encrypted )?secret key"),
    ("literal credential", r#"(?i)["']?(?:client[-_]key|api[-_]key|access[-_]token|refresh[-_]token|password|private[-_]key|aws_secret_access_key)["']?\s*[:=]\s*["']([^"'\r\n]{8,})["']"#),
].into_iter().map(|(name, pattern)| (name, Regex::new(pattern).unwrap())).collect()
});

fn inspect(path: &str, bytes: &[u8], blob: Option<&str>) -> Vec<String> {
    let mut issues = Vec::new();
    if blob.is_none()
        && (BLOCKED.is_match(path)
            || (path.starts_with("docs/")
                && !matches!(path, "docs/DEVELOPMENT.md" | "docs/media/ltac-demo.gif")))
    {
        issues.push(format!("{path}: private, generated or internal-only file"));
    }
    if bytes.contains(&0) {
        return issues;
    }
    let text = String::from_utf8_lossy(bytes);
    for (name, pattern) in RULES.iter() {
        for captures in pattern.captures_iter(&text) {
            let prefix = &text[..captures.get(0).unwrap().start()];
            if matches!(
                captures.get(1).map(|s| s.as_str()),
                Some("test-key" | "saved-key")
            ) && path.ends_with(".rs")
                && prefix.contains("#[cfg(test)]")
            {
                continue;
            }
            let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
            let id = blob.map(|s| format!(" ({:.12})", s)).unwrap_or_default();
            issues.push(format!("{path}:{line}{id}: {name}"));
        }
    }
    issues
}

pub fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = command("git").current_dir(root).args(args).output()?;
    ensure!(output.status.success(), "Git {} failed", args[0]);
    Ok(String::from_utf8(output.stdout)?)
}

fn history(root: &Path, findings: &mut Vec<String>) -> Result<usize> {
    let listing = git(root, &["rev-list", "--objects", "--all"])?;
    let objects: Vec<_> = listing
        .lines()
        .filter_map(|line| line.split_once(' '))
        .collect();
    // Use a seekable request file to avoid deadlocking on two full pipes.
    let mut requests = tempfile::tempfile()?;
    for (id, _) in &objects {
        writeln!(requests, "{id}")?;
    }
    requests.rewind()?;
    let mut child = command("git")
        .current_dir(root)
        .args(["cat-file", "--batch"])
        .stdin(requests)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stream = BufReader::new(child.stdout.take().unwrap());
    let mut checked = 0;
    let mut data = Vec::new();
    for (id, path) in objects {
        let mut header = String::new();
        stream.read_line(&mut header)?;
        let fields: Vec<_> = header.split_whitespace().collect();
        ensure!(
            fields.len() == 3 && fields[0] == id,
            "Cannot read Git object {id}"
        );
        let size = fields[2].parse::<usize>()?;
        data.resize(size + 1, 0);
        stream.read_exact(&mut data)?;
        ensure!(data[size] == b'\n', "Malformed Git object stream");
        if fields[1] == "blob" {
            findings.extend(inspect(path, &data[..size], Some(id)));
            checked += 1;
        }
    }
    ensure!(child.wait()?.success(), "Git history read failed");
    Ok(checked)
}

pub fn check(root: &Path, mode: Option<&str>) -> Result<()> {
    let root = root.canonicalize()?;
    let mut findings = vec![];
    let mut checked = 0;
    if mode == Some("--history") {
        checked = history(&root, &mut findings)?;
    } else {
        let args: &[&str] = match mode {
            Some("--staged") => &[
                "diff",
                "--cached",
                "--name-only",
                "--diff-filter=ACMR",
                "-z",
            ],
            None => &[
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ],
            _ => anyhow::bail!("Expected --staged or --history"),
        };
        let listing = git(&root, args)?;
        for path in listing.split_terminator('\0').collect::<BTreeSet<_>>() {
            let content = if mode.is_some() {
                let output = command("git")
                    .current_dir(&root)
                    .args(["show", &format!(":{path}")])
                    .output()?;
                ensure!(output.status.success(), "Cannot read staged {path}");
                output.stdout
            } else {
                let file = root.join(path);
                if !file.try_exists()? {
                    continue;
                }
                ensure!(
                    file.canonicalize()?.starts_with(&root),
                    "{path} resolves outside the repository"
                );
                fs::read(file).with_context(|| format!("Cannot read {path}"))?
            };
            findings.extend(inspect(path, &content, None));
            checked += 1;
        }
    }
    for issue in &findings {
        eprintln!("{issue}");
    }
    ensure!(findings.is_empty(), "Repository inspection failed");
    println!("Repository checks passed for {checked} files/blobs.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rules_redact_credentials_and_check_binary_paths() {
        let token = format!("ghp_{}", "A".repeat(36));
        let issues = inspect("tests/test.rs", token.as_bytes(), None);
        assert_eq!(issues, ["tests/test.rs:1: GitHub token"]);
        let literal = format!("client-key=\"{}\"", "unexpected-credential");
        assert!(inspect("src/main.rs", literal.as_bytes(), None)[0].contains("literal credential"));
        for path in [
            ".env.production",
            "nested/signing.key",
            "docs/private.md",
            "config.json",
            "local/code",
            "bin/a.exe",
            "nested/WebView2/state",
        ] {
            assert!(!inspect(path, &[0], None).is_empty(), "{path}");
        }
        for path in [
            "Cargo.lock",
            "desktop/Cargo.lock",
            "resources/fonts/pretendard/OFL.txt",
            "docs/DEVELOPMENT.md",
        ] {
            assert!(inspect(path, b"safe", None).is_empty(), "{path}");
        }
    }
    #[test]
    fn staged_scan_reads_index_even_after_worktree_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        git(dir, &["init", "--quiet"])?;
        fs::write(dir.join("example.txt"), format!("ghp_{}", "B".repeat(36)))?;
        git(dir, &["add", "example.txt"])?;
        fs::write(dir.join("example.txt"), "safe")?;
        assert!(check(dir, Some("--staged")).is_err());
        check(dir, None)?;
        fs::write(dir.join(".env"), "safe")?;
        git(dir, &["add", "-f", ".env", "example.txt"])?;
        assert!(check(dir, Some("--staged")).is_err());
        Ok(())
    }
}
