use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;
use std::{fs, io::Write, path::PathBuf, time::Duration};

#[derive(Deserialize)]
struct Release {
    version: String,
    platforms: Platforms,
}
#[derive(Deserialize)]
struct Platforms {
    #[serde(rename = "windows-x86_64")]
    windows: Artifact,
}
#[derive(Deserialize)]
struct Artifact {
    url: String,
    signature: String,
}

fn decode(text: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(text.trim())?)?)
}

fn config() -> Result<(String, PublicKey)> {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../installer/release.json"))?;
    let updater = &config["updater"];
    let url = updater["endpoint"]
        .as_str()
        .context("Missing release URL")?;
    let key = decode(
        updater["publicKey"]
            .as_str()
            .context("Missing release key")?,
    )?;
    Ok((url.into(), PublicKey::decode(&key)?))
}

fn artifact(version: &Version) -> String {
    format!("LTAC_{version}_x64-setup.exe")
}

fn pending_version() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Missing local data directory")?)
            .join("com.ltac.desktop")
            .join("update-pending-version"),
    )
}

pub fn completed_update() -> bool {
    static COMPLETED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *COMPLETED.get_or_init(|| {
        pending_version().is_ok_and(|path| {
            fs::read_to_string(&path)
                .is_ok_and(|version| version.trim() == env!("CARGO_PKG_VERSION"))
                && fs::remove_file(path).is_ok()
        })
    })
}

pub async fn check(installing: impl FnOnce()) -> Result<bool> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.try_lock().context("Update in progress")?;
    let (endpoint, key) = config()?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(90))
        .build()?;
    let release: Release = client
        .get(endpoint)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let version = Version::parse(&release.version)?;
    if version <= Version::parse(env!("CARGO_PKG_VERSION"))? {
        return Ok(false);
    }
    let file = artifact(&version);
    let target = release.platforms.windows;
    ensure!(
        target.url
            == format!("https://github.com/mightyidler/LTAC/releases/download/v{version}/{file}"),
        "Invalid update URL"
    );
    let signature = Signature::decode(&decode(&target.signature)?)?;
    installing();
    let bytes = client
        .get(target.url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    key.verify(&bytes, &signature, true)?;
    ensure!(
        signature
            .trusted_comment()
            .split_whitespace()
            .any(|part| part == format!("file:{file}")),
        "Unexpected installer name"
    );
    let mut installer = tempfile::Builder::new()
        .prefix("LTAC-")
        .suffix(".exe")
        .tempfile()?;
    installer.write_all(&bytes)?;
    let path = installer.into_temp_path();
    tokio::task::spawn_blocking(move || {
        let pending = pending_version()?;
        fs::create_dir_all(
            pending
                .parent()
                .context("Missing update marker directory")?,
        )?;
        fs::write(&pending, version.to_string())?;
        let result = launch(path);
        if result.is_err() {
            let _ = fs::remove_file(pending);
        }
        result
    })
    .await??;
    Ok(true)
}

fn launch(path: tempfile::TempPath) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::w,
    };
    let executable: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // The per-machine NSIS installer prompts for elevation and relaunches LTAC.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("runas"),
            executable.as_ptr(),
            w!("/P /UPDATE /R"),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(result as usize > 32, "Could not start installer");
    path.keep()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn published_format_matches_release_configuration() {
        let (url, _) = config().unwrap();
        assert!(url.ends_with("/download/update.json"));
        let release: Release = serde_json::from_str(include_str!("../../update.json")).unwrap();
        let sig =
            Signature::decode(&decode(&release.platforms.windows.signature).unwrap()).unwrap();
        assert!(
            sig.trusted_comment()
                .contains(&artifact(&Version::parse(&release.version).unwrap()))
        );
    }
}
