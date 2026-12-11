//! Self-extracting artifact container.
//!
//! Layout: `[launcher bytes][zip bytes][zip_len: u64 LE][MAGIC: 8 bytes]`
//!
//! Appending trailing bytes after an ELF is safe: the loader reads only the
//! program headers. The footer lets the runtime locate the archive without
//! scanning for ZIP signatures.

use crate::manifest::Manifest;
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const TRAILER_MAGIC: &[u8; 8] = b"CRAM0001";
pub const TRAILER_LEN: u64 = 16;
pub const MANIFEST_MEMBER: &str = "manifest.json";
pub const SBOM_MEMBER: &str = "sbom.cdx.json";
pub const NOTICES_MEMBER: &str = "THIRD_PARTY_NOTICES";
pub const BWRAP_MEMBER: &str = "mechanism/bwrap";
pub const PROOT_MEMBER: &str = "mechanism/proot";

/// Append a ZIP archive and trailer to a launcher, producing the runnable artifact.
pub fn assemble(launcher: &[u8], zip: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(launcher.len() + zip.len() + TRAILER_LEN as usize);
    out.extend_from_slice(launcher);
    out.extend_from_slice(zip);
    out.extend_from_slice(&(zip.len() as u64).to_le_bytes());
    out.extend_from_slice(TRAILER_MAGIC);
    out
}

/// Whether `bytes` ends with the artifact trailer magic, i.e. is an assembled
/// cram artifact rather than a pointer or other payload.
pub fn looks_like_artifact(bytes: &[u8]) -> bool {
    bytes.ends_with(TRAILER_MAGIC)
}

/// Locate `(offset, len)` of the appended ZIP within `reader`.
pub fn locate_zip<R: Read + Seek>(reader: &mut R) -> Result<(u64, u64)> {
    let file_len = reader.seek(SeekFrom::End(0))?;
    if file_len < TRAILER_LEN {
        bail!("file is too small to be a cram artifact");
    }
    reader.seek(SeekFrom::End(-(TRAILER_LEN as i64)))?;
    let mut trailer = [0u8; TRAILER_LEN as usize];
    reader.read_exact(&mut trailer)?;
    if &trailer[8..16] != TRAILER_MAGIC {
        bail!("missing payload trailer: not a cram artifact");
    }
    let mut zip_len = [0u8; 8];
    zip_len.copy_from_slice(&trailer[0..8]);
    let zip_len = u64::from_le_bytes(zip_len);
    let zip_start = file_len
        .checked_sub(TRAILER_LEN)
        .and_then(|n| n.checked_sub(zip_len))
        .context("artifact trailer is corrupt (zip length exceeds file)")?;
    Ok((zip_start, zip_len))
}

/// Read the ZIP bytes out of an artifact stream.
pub fn read_zip_bytes<R: Read + Seek>(reader: &mut R) -> Result<Vec<u8>> {
    let (start, len) = locate_zip(reader)?;
    reader.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; len as usize];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

/// Read a named member from an artifact stream.
pub fn read_member<R: Read + Seek>(reader: &mut R, name: &str) -> Result<Vec<u8>> {
    let zip_bytes = read_zip_bytes(reader)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))?;
    let mut file = archive
        .by_name(name)
        .with_context(|| format!("artifact has no member `{name}`"))?;
    let mut buf = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

/// Whether an artifact stream contains a given member.
pub fn member_exists<R: Read + Seek>(reader: &mut R, name: &str) -> Result<bool> {
    let zip_bytes = read_zip_bytes(reader)?;
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_bytes))?;
    let exists = archive.by_name(name).is_ok();
    Ok(exists)
}

/// Read and parse the embedded manifest from an artifact stream.
pub fn read_manifest<R: Read + Seek>(reader: &mut R) -> Result<Manifest> {
    let bytes = read_member(reader, MANIFEST_MEMBER)?;
    serde_json::from_slice(&bytes).context("embedded manifest is not valid JSON")
}

/// Convenience: read the manifest from a file path.
pub fn read_manifest_from_path(path: &Path) -> Result<Manifest> {
    let mut file =
        File::open(path).with_context(|| format!("cannot open artifact {}", path.display()))?;
    read_manifest(&mut file)
}

/// Write an assembled artifact and mark it executable.
pub fn write_artifact(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file =
        File::create(path).with_context(|| format!("cannot create artifact {}", path.display()))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = file.metadata()?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// Convenience: open the currently running executable and read its manifest.
pub fn read_manifest_from_self() -> Result<Manifest> {
    let self_path = std::env::current_exe().context("cannot resolve current executable")?;
    read_manifest_from_path(&self_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{
        Compat, GcPolicy, Manifest, StoreSpec, SCHEMA_VERSION, STANDARD_UNIVERSE,
    };
    use std::collections::BTreeMap;

    fn sample_manifest() -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: "demo".into(),
            version: "1.2.3".into(),
            store: StoreSpec {
                universe: STANDARD_UNIVERSE.into(),
            },
            payload: Vec::new(),
            binary: crate::manifest::BinarySpec {
                path: "/nix/store/xxx-demo/bin/demo".into(),
                argv: Vec::new(),
                cwd: None,
                relocatable: false,
            },
            services: None,
            env: BTreeMap::new(),
            compat: Compat {
                arch: "x86_64".into(),
                glibc_min: "2.17".into(),
            },
            fingerprint: "sha256:deadbeef".into(),
            gc: GcPolicy { max_age_days: 30 },
            licenses: Vec::new(),
            update: None,
            signatures: Vec::new(),
            signers: Vec::new(),
        }
    }

    fn zip_with_manifest(manifest: &Manifest) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let cursor = Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file(MANIFEST_MEMBER, stored).unwrap();
        writer
            .write_all(&manifest.to_json_bytes_pretty().unwrap())
            .unwrap();
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn round_trips_manifest_through_trailer() {
        let manifest = sample_manifest();
        let artifact_bytes = assemble(b"#!fake-elf-launcher\n", &zip_with_manifest(&manifest));
        let mut cursor = Cursor::new(artifact_bytes);
        let got = read_manifest(&mut cursor).unwrap();
        assert_eq!(got.name, "demo");
        assert_eq!(got.version, "1.2.3");
        assert_eq!(got.binary.path, "/nix/store/xxx-demo/bin/demo");
    }

    #[test]
    fn locates_zip_offset_correctly() {
        let launcher = vec![0u8; 4096];
        let zip = zip_with_manifest(&sample_manifest());
        let artifact_bytes = assemble(&launcher, &zip);
        let mut cursor = Cursor::new(artifact_bytes);
        let (start, len) = locate_zip(&mut cursor).unwrap();
        assert_eq!(start, launcher.len() as u64);
        assert_eq!(len, zip.len() as u64);
    }

    #[test]
    fn rejects_file_without_trailer() {
        let mut cursor = Cursor::new(b"this is not an artifact".to_vec());
        assert!(read_manifest(&mut cursor).is_err());
    }
}
