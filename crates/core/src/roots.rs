//! Per-app GC roots. Each installed app writes the set of store paths it needs
//! so the collector never removes a path another app still uses.

use crate::manifest::Manifest;
use crate::store;
use anyhow::{Context, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;

pub fn roots_dir() -> Result<PathBuf> {
    Ok(store::root()?.join("roots"))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn root_path(name: &str) -> Result<PathBuf> {
    Ok(roots_dir()?.join(format!("{}.roots", sanitize(name))))
}

/// Record (or refresh) this app's roots. Idempotent.
pub fn write_root(manifest: &Manifest) -> Result<()> {
    let dir = roots_dir()?;
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating roots dir {}", dir.display()))?;
    let mut paths: Vec<&str> = manifest.store_paths().collect();
    paths.sort_unstable();
    let file = root_path(&manifest.name)?;
    std::fs::write(&file, paths.join("\n"))
        .with_context(|| format!("writing GC root {}", file.display()))?;
    Ok(())
}

/// Union of every registered app's roots.
pub fn read_roots() -> Result<BTreeSet<String>> {
    let dir = roots_dir()?;
    let mut set = BTreeSet::new();
    if !dir.exists() {
        return Ok(set);
    }
    for entry in std::fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("roots") {
            continue;
        }
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("reading GC root {}", path.display()))?;
        for line in content.lines() {
            let line = line.trim();
            if !line.is_empty() {
                set.insert(line.to_string());
            }
        }
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{BinarySpec, Compat, GcPolicy, Manifest, StoreSpec, SCHEMA_VERSION};

    fn manifest(name: &str, paths: &[&str]) -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: name.into(),
            version: "1".into(),
            store: StoreSpec {
                universe: "standard".into(),
            },
            payload: paths
                .iter()
                .map(|p| crate::manifest::PayloadEntry {
                    path: (*p).into(),
                    nar_hash: "sha256-x".into(),
                    nar_size: 0,
                    member: String::new(),
                    references: Vec::new(),
                })
                .collect(),
            binary: BinarySpec {
                path: "/nix/store/x/bin/x".into(),
                argv: Vec::new(),
                cwd: None,
                relocatable: false,
            },
            services: None,
            env: Default::default(),
            compat: Compat {
                arch: "x86_64".into(),
                glibc_min: "2.17".into(),
            },
            fingerprint: "fp".into(),
            gc: GcPolicy { max_age_days: 30 },
            licenses: Vec::new(),
            update: None,
            signatures: Vec::new(),
            signers: Vec::new(),
        }
    }

    #[test]
    fn writes_and_reads_roots() {
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("CRAM_DATA_HOME", home.path());

        write_root(&manifest("app one", &["/nix/store/a", "/nix/store/b"])).unwrap();
        write_root(&manifest("app-two", &["/nix/store/b", "/nix/store/c"])).unwrap();

        let roots = read_roots().unwrap();
        assert_eq!(roots.len(), 3);
        assert!(roots.contains("/nix/store/a"));
        assert!(roots.contains("/nix/store/c"));
    }
}
