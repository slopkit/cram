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
    parse_path_info(&output.stdout)
}

/// Parse `nix path-info --json`, accepting either an array of entries (older
/// Nix) or an object keyed by store path (newer Nix).
pub fn parse_path_info(bytes: &[u8]) -> Result<Vec<ClosureEntry>> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).context("could not parse `nix path-info --json`")?;
    let items: Vec<serde_json::Value> = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => map
            .into_iter()
            .map(|(key, mut entry)| {
                if let serde_json::Value::Object(fields) = &mut entry {
                    fields
                        .entry("path")
                        .or_insert(serde_json::Value::String(key));
                }
                entry
            })
            .collect(),
        other => bail!("unexpected `nix path-info --json` shape: {other}"),
    };
    items
        .into_iter()
        .map(|item| serde_json::from_value(item).context("invalid `nix path-info` entry"))
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_array_and_map_path_info() {
        let array =
            br#"[{"path":"/nix/store/a","narHash":"sha256-x","narSize":1,"references":[]}]"#;
        let parsed = parse_path_info(array).unwrap();
        assert_eq!(parsed[0].path, "/nix/store/a");

        let map = br#"{"/nix/store/b":{"narHash":"sha256-y","narSize":2,"references":[]}}"#;
        let parsed = parse_path_info(map).unwrap();
        assert_eq!(parsed[0].path, "/nix/store/b");
        assert_eq!(parsed[0].nar_hash, "sha256-y");
        assert_eq!(parsed[0].nar_size, 2);
    }
}
