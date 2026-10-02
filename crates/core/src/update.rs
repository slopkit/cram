//! `app update`: fetch a replacement artifact, validate it, and atomically
//! replace the running executable.
//!
//! Signature verification (minisign) lands in milestone 4; when a public key is
//! configured we fail closed rather than install an unverified binary.

use crate::artifact;
use crate::manifest::Manifest;
use anyhow::{bail, Context, Result};
use std::io::Cursor;
use std::path::Path;
use std::process::Command;

pub fn run(self_path: &Path, manifest: &Manifest) -> Result<()> {
    let spec = manifest
        .update
        .as_ref()
        .context("this app does not define an update source")?;

    if spec.public_key.is_some() {
        bail!("signed updates are not implemented yet (milestone 4); refusing to update");
    }

    let bytes = fetch(&spec.url)?;

    let mut cursor = Cursor::new(&bytes);
    let new_manifest =
        artifact::read_manifest(&mut cursor).context("downloaded file is not an artifact")?;
    if new_manifest.name != manifest.name {
        bail!(
            "update name mismatch: got `{}`, expected `{}`",
            new_manifest.name,
            manifest.name
        );
    }

    replace(self_path, &bytes)?;
    if std::env::var_os("CRAM_QUIET").is_none() {
        eprintln!(
            "cram: updated {} {} -> {}",
            manifest.name, manifest.version, new_manifest.version
        );
    }
    Ok(())
}

fn fetch(url: &str) -> Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).with_context(|| format!("reading update from {path}"));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        let output = Command::new("curl")
            .args(["-fsSL", url])
            .output()
            .context("failed to run `curl` (required for http updates)")?;
        if !output.status.success() {
            bail!(
                "curl failed for {url}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return Ok(output.stdout);
    }
    std::fs::read(url).with_context(|| format!("reading update from {url}"))
}

fn replace(self_path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = self_path
        .parent()
        .context("running executable has no parent directory")?;
    let file_name = self_path
        .file_name()
        .context("running executable has no file name")?;
    let tmp = dir.join(format!(".{}.new", file_name.to_string_lossy()));

    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&tmp, perms)?;
    }
    // Renaming over the running executable is safe on Linux: the running inode
    // stays alive until the process exits.
    std::fs::rename(&tmp, self_path)
        .with_context(|| format!("atomically replacing {}", self_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{
        BinarySpec, Compat, GcPolicy, Manifest, StoreSpec, UpdateSpec, SCHEMA_VERSION,
    };
    use std::io::Write;

    fn manifest_with_update(url: &str) -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: "demo".into(),
            version: "1.0.0".into(),
            store: StoreSpec {
                universe: "standard".into(),
            },
            payload: Vec::new(),
            binary: BinarySpec {
                path: "/nix/store/x/bin/x".into(),
                argv: Vec::new(),
                cwd: None,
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
            update: Some(UpdateSpec {
                url: url.into(),
                public_key: None,
            }),
        }
    }

    fn artifact_bytes(manifest: &Manifest) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        writer
            .start_file(
                artifact::MANIFEST_MEMBER,
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        writer
            .write_all(&manifest.to_json_bytes_pretty().unwrap())
            .unwrap();
        let zip = writer.finish().unwrap().into_inner();
        artifact::assemble(b"#!fake-launcher\n", &zip)
    }

    #[test]
    fn updates_from_file_url_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        let new_manifest = manifest_with_update("");
        let bytes = artifact_bytes(&new_manifest);
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let manifest = manifest_with_update(&format!("file://{}", src.display()));
        run(&self_path, &manifest).unwrap();

        assert_eq!(std::fs::read(&self_path).unwrap(), bytes);
    }

    #[test]
    fn signed_update_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old").unwrap();
        let mut manifest = manifest_with_update("file:///nonexistent");
        manifest.update.as_mut().unwrap().public_key = Some("RWxxx".into());
        assert!(run(&self_path, &manifest).is_err());
    }
}
