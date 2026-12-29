mod icon;
mod package;
mod release;
mod repository;
mod sign;

use anyhow::{Context, Result, bail, ensure};
use std::{env, ffi::OsStr, path::Path, process::Command};

fn command(exe: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(exe);
    cmd.env_remove("LTAC_SIGNING_PRIVATE_KEY")
        .env_remove("LTAC_SIGNING_PRIVATE_KEY_PASSWORD");
    cmd
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd
        .status()
        .with_context(|| format!("Cannot start {cmd:?}"))?;
    ensure!(status.success(), "{cmd:?} failed ({status})");
    Ok(())
}

fn cargo(args: &[&str]) -> Result<()> {
    run(command("cargo").args(args))
}

const DESKTOP: &str = "desktop/Cargo.toml";
fn test(manifest: &str) -> Result<()> {
    cargo(&[
        "test",
        "--locked",
        "--manifest-path",
        manifest,
        "--all-targets",
    ])
}
fn build() -> Result<()> {
    cargo(&["build", "--locked", "--release", "--bins"])?;
    cargo(&[
        "build",
        "--locked",
        "--release",
        "--manifest-path",
        DESKTOP,
        "--bin",
        "LTAC",
    ])
}

fn verify() -> Result<()> {
    repository::check(Path::new("."), None)?;
    package::check()?;
    for manifest in ["tools/Cargo.toml", "Cargo.toml", DESKTOP] {
        cargo(&["fmt", "--manifest-path", manifest, "--all", "--", "--check"])?;
        cargo(&[
            "clippy",
            "--locked",
            "--manifest-path",
            manifest,
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ])?;
        test(manifest)?;
    }
    build()
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let root = Path::new(".");
    ensure!(
        root.join("installer/release.json").is_file(),
        "Run from the LTAC repository root"
    );
    match args.as_slice() {
        ["check"] => repository::check(root, None),
        ["check", mode] => repository::check(root, Some(mode)),
        ["verify-ui"] => {
            repository::check(root, None)?;
            test(DESKTOP)
        }
        ["verify"] => verify(),
        ["build"] => build(),
        ["package"] => package::create(true),
        ["package", "--unsigned"] => package::create(false),
        ["check-package"] => package::validate(true),
        ["check-package", "--unsigned"] => package::validate(false),
        ["release", version] => release::publish(root, version, verify),
        ["icon"] => icon::generate(None),
        ["icon", source] => icon::generate(Some(Path::new(source))),
        _ => bail!(
            "Usage: cargo xtask check [--staged|--history] | verify-ui | verify | build | package [--unsigned] | check-package [--unsigned] | release VERSION | icon [PNG]"
        ),
    }
}
