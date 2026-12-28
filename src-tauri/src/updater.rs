use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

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
    if std::env::args().any(|arg| arg == "--updated") {
        return true;
    }
    static COMPLETED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *COMPLETED.get_or_init(|| {
        pending_version().is_ok_and(|path| {
            fs::read_to_string(&path)
                .is_ok_and(|version| version.trim() == env!("CARGO_PKG_VERSION"))
                && fs::remove_file(path).is_ok()
        })
    })
}

fn append_chunk(bytes: &mut Vec<u8>, chunk: &[u8], limit: usize) -> Result<()> {
    ensure!(
        chunk.len() <= limit.saturating_sub(bytes.len()),
        "Update response too large"
    );
    bytes.try_reserve(chunk.len())?;
    bytes.extend_from_slice(chunk);
    Ok(())
}

async fn download(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= limit as u64),
        "Update response too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        append_chunk(&mut bytes, &chunk, limit)?;
    }
    Ok(bytes)
}

async fn stage(path: &Path, installing: impl FnOnce()) -> Result<bool> {
    let (endpoint, key) = config()?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(90))
        .build()?;
    let metadata = client.get(endpoint).send().await?.error_for_status()?;
    let release: Release = serde_json::from_slice(&download(metadata, 1024 * 1024).await?)?;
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
    let installer = client.get(target.url).send().await?.error_for_status()?;
    let bytes = download(installer, 128 * 1024 * 1024).await?;
    key.verify(&bytes, &signature, true)?;
    ensure!(
        signature
            .trusted_comment()
            .split_whitespace()
            .any(|part| part == format!("file:{file}")),
        "Unexpected installer name"
    );
    fs::File::create_new(path)?.write_all(&bytes)?;
    Ok(true)
}

const REGISTRY_KEY: &str = r"Software\LTAC\LTAC";

pub fn stage_for_installer(path: &Path, run: &str) -> Result<bool> {
    use winreg::{RegKey, enums::*};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(REGISTRY_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(stage(path, || {
        let _ = key.set_value("UpdateStatus", &format!("{run}:downloading"));
    }))
}

fn status() -> Result<String> {
    Ok(installation_key()?.get_value("UpdateStatus")?)
}

fn installation_key() -> std::io::Result<winreg::RegKey> {
    use winreg::{RegKey, enums::*};
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(REGISTRY_KEY, KEY_READ | KEY_WOW64_64KEY)
}

pub(crate) fn is_installed_desktop() -> Result<bool> {
    let root: std::ffi::OsString = installation_key()?.get_value("")?;
    let installed = Path::new(&root).join("LTAC.exe");
    Ok(std::env::current_exe()?
        .to_string_lossy()
        .eq_ignore_ascii_case(&installed.to_string_lossy()))
}

pub async fn wait_for_installation() -> Result<()> {
    ensure!(
        is_installed_desktop()?,
        "LTAC is running outside the installation directory"
    );
    let initial = status().unwrap_or_default();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if status().is_ok_and(|status| status != initial && status.ends_with(":installing")) {
            return Ok(());
        }
    }
}

pub async fn request(installing: impl FnOnce()) -> Result<bool> {
    use std::os::windows::process::CommandExt;
    let previous = status().unwrap_or_default();
    let already_running = previous.ends_with(":checking")
        || previous.ends_with(":downloading")
        || previous.ends_with(":installing")
        || previous.ends_with(":restarting");
    tokio::task::spawn_blocking(|| -> Result<()> {
        let result = std::process::Command::new("schtasks.exe")
            .args(["/Run", "/TN", "LTAC Update"])
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .output()?;
        ensure!(
            result.status.success(),
            "Could not start the LTAC update task"
        );
        Ok(())
    })
    .await??;
    let mut installing = Some(installing);
    tokio::time::timeout(Duration::from_secs(360), async {
        loop {
            let current = status().unwrap_or_default();
            if (already_running || current != previous)
                && let Some((_, phase)) = current.split_once(':')
            {
                match phase {
                    "downloading" | "installing" | "restarting" => {
                        if let Some(notify) = installing.take() {
                            notify();
                        }
                    }
                    "latest" => return Ok(false),
                    "installed" => return Ok(true),
                    "failed" => anyhow::bail!("LTAC update failed"),
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .context("LTAC update task timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chunked_download_obeys_limit_even_without_content_length() {
        let mut bytes = Vec::new();
        append_chunk(&mut bytes, b"abc", 4).unwrap();
        append_chunk(&mut bytes, b"d", 4).unwrap();
        assert!(append_chunk(&mut bytes, b"e", 4).is_err());
        assert_eq!(bytes, b"abcd");
    }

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
