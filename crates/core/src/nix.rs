//! Thin wrappers over the Nix CLI, used at **build time** only.
//!
//! The runtime never calls Nix. These helpers realize a flake, enumerate its
//! closure, and dump store paths as NARs.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::process::Command;

#[derive(Debug, Clone, Deserialize)]
pub struct ClosureEntry {
    pub path: String,
    #[serde(rename = "narHash")]
    pub nar_hash: String,
    #[serde(rename = "narSize")]
    pub nar_size: u64,
    #[serde(default)]
    pub references: Vec<String>,
}

/// Realize a flake installable and return the resulting out path.
pub fn realize(flake: &str) -> Result<String> {
    let output = Command::new("nix")
        .args(["build", "--no-link", "--print-out-paths", flake])
        .output()
        .context("failed to run `nix build`; is Nix/Lix installed?")?;
    if !output.status.success() {
        bail!(
            "`nix build {flake}` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stdout = String::from_utf8(output.stdout).context("nix build produced non-UTF8 output")?;
    let top = stdout
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .context("nix build printed no output path")?;
    Ok(top.trim().to_string())
}

/// Enumerate the transitive closure of a store path.
pub fn closure(path: &str) -> Result<Vec<ClosureEntry>> {
    let output = Command::new("nix")
        .args(["path-info", "-r", "--json", path])
        .output()
        .context("failed to run `nix path-info`")?;
    if !output.status.success() {
        bail!(
            "`nix path-info {path}` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let entries: Vec<ClosureEntry> =
        serde_json::from_slice(&output.stdout).context("could not parse `nix path-info --json`")?;
    Ok(entries)
}

/// Dump a store path as a raw NAR.
pub fn dump_path(path: &str) -> Result<Vec<u8>> {
    let output = Command::new("nix-store")
        .args(["--dump", path])
        .output()
        .context("failed to run `nix-store --dump`")?;
    if !output.status.success() {
        bail!(
            "`nix-store --dump {path}` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(output.stdout)
}
