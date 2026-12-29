use crate::{build, command, release, run, sign};
use anyhow::{Result, ensure};
use regex::Regex;
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub struct Config {
    version: String,
    resources: BTreeMap<String, String>,
    updater: Updater,
}

#[derive(Deserialize)]
struct Updater {
    #[serde(rename = "publicKey")]
    public_key: String,
}

impl Config {
    fn filename(&self) -> String {
        format!("LTAC_{}_x64-setup.exe", self.version)
    }
}

fn require(source: &str, pattern: &str) -> Result<()> {
    ensure!(
        Regex::new(pattern)?.is_match(source),
        "Missing installer safeguard: {pattern}"
    );
    Ok(())
}

pub fn check() -> Result<Config> {
    let config: Config = serde_json::from_slice(&fs::read("installer/release.json")?)?;
    release::check_versions(Path::new("."), &config.version)?;
    let recipe = fs::read_to_string("installer/LTAC.nsi")?;
    for pattern in [
        r"(?m)^RequestExecutionLevel admin\r?$",
        r"!insertmacro Service Install",
        r"!insertmacro Service Remove",
        r"Sysnative\\WindowsPowerShell\\.*Manage-Service\.ps1",
        r"(?s)Function \.onInstFailed.*?\$UpdatePaused == 1\s+!insertmacro UpdateGuard Resume",
        r"(?s)!insertmacro UpdateGuard Pause.*?StrCpy \$UpdatePaused 1.*?!insertmacro Service Stop",
        r"!insertmacro Service Stop\s+StrCpy \$UpdatePaused 0\s+ClearErrors\s+File .*LTAC\.exe",
    ] {
        require(&recipe, pattern)?;
    }
    require(
        &fs::read_to_string("tools/Update-LTAC.ps1")?,
        r"'Pause' -and -not \$wasEnabled\) \{ exit 2 \}",
    )?;
    let service = fs::read_to_string("tools/Manage-Service.ps1")?;
    for pattern in [
        r"Is64BitProcess",
        r"\$process\.Path -eq \$candidate\.ExecutablePath",
        r"(?s)::Open\(\$file, 'Open', 'ReadWrite', 'None'\).*Stop-Service",
    ] {
        require(&service, pattern)?;
    }
    for (name, path) in [
        ("LTAC.exe", "desktop/target/release/LTAC.exe"),
        ("ltac-service.exe", "target/release/ltac-service.exe"),
        ("ltac-cli.exe", "target/release/ltac.exe"),
    ] {
        ensure!(
            config.resources.get(name).is_some_and(|s| s == path),
            "Incorrect installer source for {name}"
        );
    }
    let lock = fs::read_to_string("desktop/Cargo.lock")?;
    ensure!(
        lock.lines().any(|line| line == "name = \"gpui\""),
        "GPUI missing"
    );
    ensure!(
        !Regex::new(r#"(?m)^name = "(?:tauri|wry|webview2-com)"\r?$"#)?.is_match(&lock)
            && !Regex::new("(?i)WebView|nsis_tauri_utils")?.is_match(&recipe),
        "Unexpected web runtime"
    );
    println!(
        "LTAC {} version and installer checks passed.",
        config.version
    );
    Ok(config)
}

fn directory(signed: bool) -> PathBuf {
    PathBuf::from(if signed {
        "local/release"
    } else {
        "local/release/unsigned"
    })
}

fn executable(folder: &str, relative: &str, fallback: &str) -> PathBuf {
    if let Some(path) = env::var_os(folder).map(|p| PathBuf::from(p).join(relative))
        && path.is_file()
    {
        return path;
    }
    fallback.into()
}

fn check_resources(config: &Config, path: &Path) -> Result<()> {
    let output = tempfile::tempdir()?;
    let zip = executable("ProgramFiles", "7-Zip/7z.exe", "7z.exe");
    run(command(zip)
        .arg("x")
        .arg(path)
        .arg(format!("-o{}", output.path().display()))
        .arg("-y"))?;
    for (dest, src) in &config.resources {
        ensure!(
            fs::read(output.path().join(dest))? == fs::read(src)?,
            "Mismatched installer resource {dest}"
        );
    }
    println!(
        "All {} installer resources match the release build.",
        config.resources.len()
    );
    Ok(())
}

fn manifest(output: &Path, version: &str, signature: &str) -> Result<()> {
    let data = json!({
        "version":version,
        "notes":format!("LTAC {version}"),
        "pub_date":jiff::Timestamp::now().to_string(),
        "platforms":{"windows-x86_64":{
            "signature": signature,
            "url": format!("https://github.com/mightyidler/LTAC/releases/download/v{version}/LTAC_{version}_x64-setup.exe")
        }}
    });
    fs::write(
        output.join("update.json"),
        serde_json::to_string_pretty(&data)? + "\n",
    )?;
    Ok(())
}

pub fn create(signed: bool) -> Result<()> {
    let config = check()?;
    ensure!(
        !signed || env::var_os("LTAC_SIGNING_PRIVATE_KEY").is_some(),
        "Missing signing key. Use --unsigned for local testing"
    );
    build()?;
    for source in config.resources.values() {
        ensure!(Path::new(source).is_file(), "Missing {source}");
    }
    let directory = directory(signed);
    fs::create_dir_all(&directory)?;
    // Do not replace the last good installer until compression and verification succeed.
    let staging = tempfile::Builder::new()
        .prefix(".build-")
        .tempdir_in(env::current_dir()?.join(&directory))?;
    let filename = config.filename();
    let path = staging.path().join(&filename);
    let compiler = env::var_os("LTAC_MAKENSIS")
        .map(PathBuf::from)
        .unwrap_or_else(|| executable("ProgramFiles(x86)", "NSIS/makensis.exe", "makensis.exe"));
    run(command(compiler)
        .args(["/V3", "/WX"])
        .arg(format!("/DVERSION={}", config.version))
        .arg(format!("/DOUTPUT={}", path.display()))
        .arg("installer/LTAC.nsi"))?;
    check_resources(&config, &path)?;
    if signed {
        sign::sign(&path, &filename, &config.updater.public_key)?;
        let signature = sign::verify(&path, &filename, &config.updater.public_key)?;
        manifest(staging.path(), &config.version, &signature)?;
        for name in [format!("{filename}.sig"), "update.json".into()] {
            fs::rename(staging.path().join(&name), directory.join(&name))?;
        }
    }
    fs::rename(path, directory.join(&filename))?;
    println!("Created {}", directory.join(filename).display());
    Ok(())
}

pub fn validate(signed: bool) -> Result<()> {
    let config = check()?;
    let filename = config.filename();
    let dir = directory(signed);
    let path = dir.join(&filename);
    check_resources(&config, &path)?;
    if signed {
        let signature = sign::verify(&path, &filename, &config.updater.public_key)?;
        let data: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("update.json"))?)?;
        let artifact = &data["platforms"]["windows-x86_64"];
        ensure!(
            data["version"] == config.version
                && artifact["signature"] == signature
                && artifact["url"]
                    == format!(
                        "https://github.com/mightyidler/LTAC/releases/download/v{}/{filename}",
                        config.version
                    ),
            "Update manifest does not match the signed installer"
        );
    }
    Ok(())
}

#[test]
fn manifest_keeps_legacy_endpoint_unchanged() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let legacy = temp.path().join("update.json");
    fs::write(&legacy, "legacy")?;
    let dir = temp.path().join("local/release");
    fs::create_dir_all(&dir)?;
    manifest(&dir, "1.2.3", "signature")?;
    assert_eq!(fs::read_to_string(legacy)?, "legacy");
    let data: serde_json::Value = serde_json::from_slice(&fs::read(dir.join("update.json"))?)?;
    let target = &data["platforms"]["windows-x86_64"];
    assert_eq!(target["signature"], "signature");
    assert_eq!(
        target["url"],
        "https://github.com/mightyidler/LTAC/releases/download/v1.2.3/LTAC_1.2.3_x64-setup.exe"
    );
    Ok(())
}
