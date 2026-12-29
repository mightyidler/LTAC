//! Sign the installer and validate it with the same verifier used by the desktop.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use minisign::{PublicKeyBox, SecretKeyBox};
use minisign_verify::{PublicKey, Signature};
use std::{env, fs, path::Path};

fn decode(encoded: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(encoded.trim())?)?)
}

pub fn sign(path: &Path, expected: &str, public_key: &str) -> Result<()> {
    let encoded = env::var("LTAC_SIGNING_PRIVATE_KEY").context("Missing release signing key")?;
    let password = env::var("LTAC_SIGNING_PRIVATE_KEY_PASSWORD").unwrap_or_default();
    sign_with_key(path, expected, public_key, &encoded, password)
}

fn sign_with_key(
    path: &Path,
    expected: &str,
    public_key: &str,
    encoded: &str,
    password: String,
) -> Result<()> {
    let public = PublicKeyBox::from_string(&decode(public_key)?)?.into_public_key()?;
    let secret = SecretKeyBox::from_string(&decode(encoded)?)?.into_secret_key(Some(password))?;
    let signature = minisign::sign(
        Some(&public),
        &secret,
        fs::File::open(path)?,
        Some(&format!("file:{expected}")),
        None,
    )?;
    fs::write(
        path.with_extension("exe.sig"),
        STANDARD.encode(signature.to_string()),
    )?;
    Ok(())
}

pub fn verify(path: &Path, expected: &str, public_key: &str) -> Result<String> {
    ensure!(
        path.file_name().and_then(|s| s.to_str()) == Some(expected),
        "Incorrect installer filename"
    );
    let key = PublicKey::decode(&decode(public_key)?)?;
    let text = fs::read_to_string(path.with_extension("exe.sig"))?;
    let signature = Signature::decode(&decode(&text)?)?;
    let mut bytes = fs::read(path)?;
    ensure!(
        !bytes.is_empty() && bytes.len() <= 128 * 1024 * 1024,
        "Installer outside desktop size limits"
    );
    key.verify(&bytes, &signature, true)?;
    ensure!(
        signature
            .trusted_comment()
            .split_whitespace()
            .any(|part| part == format!("file:{expected}")),
        "Signed filename does not match"
    );
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    ensure!(
        key.verify(&bytes, &signature, true).is_err(),
        "Tampered installer accepted"
    );
    Ok(text.trim().to_owned())
}

#[test]
fn encrypted_key_signs_an_updater_compatible_artifact() -> Result<()> {
    let password = String::from("test-only");
    let minisign::KeyPair { pk, sk } =
        minisign::KeyPair::generate_encrypted_keypair(Some(password.clone()))?;
    let public = STANDARD.encode(pk.to_box()?.to_string());
    let encoded = STANDARD.encode(sk.to_box(None)?.to_string());
    let dir = tempfile::tempdir()?;
    let name = "LTAC_1.0.0_x64-setup.exe";
    let path = dir.path().join(name);
    fs::write(&path, b"test installer bytes")?;
    sign_with_key(&path, name, &public, &encoded, password)?;
    verify(&path, name, &public)?;
    Ok(())
}

#[test]
fn verify_installer_identity_and_contents() -> Result<()> {
    let minisign::KeyPair { pk, sk } = minisign::KeyPair::generate_unencrypted_keypair()?;
    let temp = tempfile::tempdir()?;
    let name = "LTAC_1.0.0_x64-setup.exe";
    let path = temp.path().join(name);
    let bytes = b"test installer bytes";
    fs::write(&path, bytes)?;
    let key = STANDARD.encode(pk.to_box()?.to_string());
    let sign_file = |file: &str| -> Result<()> {
        let sig = minisign::sign(
            Some(&pk),
            &sk,
            &bytes[..],
            Some(&format!("file:{file}")),
            None,
        )?;
        fs::write(
            path.with_extension("exe.sig"),
            STANDARD.encode(sig.to_string()),
        )?;
        Ok(())
    };
    sign_file("different.exe")?;
    assert!(verify(&path, name, &key).is_err());
    sign_file(name)?;
    verify(&path, name, &key)?;
    fs::write(&path, b"changed")?;
    assert!(verify(&path, name, &key).is_err());
    Ok(())
}
