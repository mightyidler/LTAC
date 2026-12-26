//! Build-time Minisign integration for Windows release artifacts.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign::{PublicKeyBox, SecretKeyBox};
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    let path = PathBuf::from(env::args_os().nth(1).context("Pass the installer path")?);
    let expected = format!("LTAC_{}_x64-setup.exe", env!("CARGO_PKG_VERSION"));
    ensure!(
        path.file_name().and_then(|name| name.to_str()) == Some(&expected),
        "Unexpected installer filename"
    );
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../installer/release.json"))?;
    let public_key = config["updater"]["publicKey"]
        .as_str()
        .context("Missing update public key")?;
    let public = PublicKeyBox::from_string(&String::from_utf8(STANDARD.decode(public_key)?)?)?
        .into_public_key()?;
    // Read from the environment to keep the private key out of arguments and logs.
    let encoded = env::var("LTAC_SIGNING_PRIVATE_KEY").context("Missing release signing key")?;
    let password = env::var("LTAC_SIGNING_PRIVATE_KEY_PASSWORD").unwrap_or_default();
    let data = String::from_utf8(STANDARD.decode(encoded.trim())?)
        .context("Invalid release signing key encoding")?;
    let secret = SecretKeyBox::from_string(&data)?.into_secret_key(Some(password))?;
    let signature = minisign::sign(
        Some(&public),
        &secret,
        fs::File::open(&path)?,
        Some(&format!("file:{expected}")),
        None,
    )?;
    fs::write(
        path.with_extension("exe.sig"),
        STANDARD.encode(signature.to_string()),
    )?;
    Ok(())
}

#[test]
fn signature_is_compatible_with_the_installed_verifier() -> Result<()> {
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair()?;
    let file = b"test installer bytes";
    let comment = "file:LTAC_0.1.12_x64-setup.exe";
    let signature = minisign::sign(Some(&pk), &sk, &file[..], Some(comment), None)?;
    let verifier = minisign_verify::PublicKey::decode(&pk.to_box()?.to_string())?;
    let signature = minisign_verify::Signature::decode(&signature.to_string())?;
    verifier.verify(file, &signature, true)?;
    assert_eq!(signature.trusted_comment(), comment);
    assert!(
        verifier
            .verify(b"changed installer bytes", &signature, true)
            .is_err()
    );
    Ok(())
}
