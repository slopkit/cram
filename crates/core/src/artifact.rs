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

/// A static helper binary an artifact can carry (bwrap, proot).
pub struct BundledMechanism {
    /// File name under `<data>/cram/bin`.
    pub name: &'static str,
    /// Member that holds the binary as it is. Launchers up to 0.2.0 read
    /// only this one.
    pub raw_member: &'static str,
    /// Member that holds the binary zstd-compressed, with a checksum of the
    /// binary in the frame. Stripped and compressed, proot and bwrap take
    /// 0.53 MB of an artifact instead of 2.12 MB.
    pub zstd_member: &'static str,
}

pub const BWRAP: BundledMechanism = BundledMechanism {
    name: "bwrap",
    raw_member: "mechanism/bwrap",
    zstd_member: "mechanism/bwrap.zst",
};
pub const PROOT: BundledMechanism = BundledMechanism {
    name: "proot",
    raw_member: "mechanism/proot",
    zstd_member: "mechanism/proot.zst",
};
pub const BUNDLED_MECHANISMS: [&BundledMechanism; 2] = [&BWRAP, &PROOT];

/// Whether `launcher` reads the compressed mechanism members. A launcher that
/// does has their names in its binary. One built before the compressed form
/// existed looks for the raw members only, and would start the app without a
/// bundled mechanism.
pub fn launcher_reads_zstd_mechanisms(launcher: &[u8]) -> bool {
    BUNDLED_MECHANISMS.iter().all(|mechanism| {
        let name = mechanism.zstd_member.as_bytes();
        launcher.windows(name.len()).any(|window| window == name)
    })
}

impl BundledMechanism {
    /// The `(member name, bytes)` to store `binary` under: compressed for a
    /// launcher that reads that, as it is otherwise.
    pub fn pack(&self, compress: bool, binary: &[u8]) -> Result<(String, Vec<u8>)> {
        if !compress {
            return Ok((self.raw_member.to_string(), binary.to_vec()));
        }
        let mut compressor = zstd::bulk::Compressor::new(crate::payload::ZSTD_LEVEL)?;
        // The checksum is what lets the launcher refuse a damaged binary
        // instead of installing it. The frame also records the size.
        compressor.set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true))?;
        let compressed = compressor
            .compress(binary)
            .with_context(|| format!("compressing {}", self.name))?;
        Ok((self.zstd_member.to_string(), compressed))
    }

    /// The binary an artifact carries, from the compressed member or the raw
    /// one. `None` when the artifact has neither.
    pub fn read(&self, archive: &mut Archive) -> Result<Option<Vec<u8>>> {
        if let Some(compressed) = member_bytes(archive, self.zstd_member)? {
            // zstd checks the size and the checksum the packer wrote, so a
            // damaged member fails here.
            let binary = zstd::decode_all(&compressed[..])
                .with_context(|| format!("bundled {} is damaged", self.name))?;
            return Ok(Some(binary));
        }
        member_bytes(archive, self.raw_member)
    }
}

/// The ZIP of an artifact, held in memory.
pub type Archive = zip::ZipArchive<Cursor<Vec<u8>>>;

/// Open the ZIP of an artifact stream.
pub fn open_archive<R: Read + Seek>(reader: &mut R) -> Result<Archive> {
    Ok(zip::ZipArchive::new(Cursor::new(read_zip_bytes(reader)?))?)
}

/// A member's bytes, or `None` when the archive has no such member. The ZIP
/// reader checks the member's CRC-32.
fn member_bytes(archive: &mut Archive, name: &str) -> Result<Option<Vec<u8>>> {
    // `by_name`, like every other read of the archive: `by_index` is a
    // different code path in the zip crate and adds 30 KB to the launcher.
    let mut file = match archive.by_name(name) {
        Ok(file) => file,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("reading artifact member `{name}`")),
    };
    let mut buf = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut buf)
        .with_context(|| format!("reading artifact member `{name}`"))?;
    Ok(Some(buf))
}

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

    fn archive_with(members: &[(String, Vec<u8>)]) -> Archive {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in members {
            writer.start_file(name.as_str(), stored).unwrap();
            writer.write_all(bytes).unwrap();
        }
        zip::ZipArchive::new(writer.finish().unwrap()).unwrap()
    }

    /// Compressible bytes standing in for a mechanism binary.
    fn binary() -> Vec<u8> {
        b"static helper ".repeat(4096)
    }

    #[test]
    fn compressed_mechanism_reads_back() {
        let (member, packed) = PROOT.pack(true, &binary()).unwrap();
        assert_eq!(member, "mechanism/proot.zst");
        assert!(packed.len() < binary().len() / 10);
        let mut archive = archive_with(&[(member, packed)]);
        assert_eq!(PROOT.read(&mut archive).unwrap(), Some(binary()));
        assert_eq!(BWRAP.read(&mut archive).unwrap(), None);
    }

    #[test]
    fn mechanism_stays_raw_for_a_launcher_that_does_not_name_the_compressed_members() {
        let old_launcher = b"\x7fELF... mechanism/bwrap mechanism/proot";
        assert!(!launcher_reads_zstd_mechanisms(old_launcher));
        let launcher = b"\x7fELF... mechanism/bwrap.zst mechanism/proot.zst";
        assert!(launcher_reads_zstd_mechanisms(launcher));

        let (member, packed) = BWRAP.pack(false, &binary()).unwrap();
        assert_eq!(member, "mechanism/bwrap");
        assert_eq!(packed, binary());
        let mut archive = archive_with(&[(member, packed)]);
        assert_eq!(BWRAP.read(&mut archive).unwrap(), Some(binary()));
    }

    #[test]
    fn damaged_compressed_mechanism_is_refused() {
        let (member, packed) = PROOT.pack(true, &binary()).unwrap();

        // The ZIP's CRC covers the bytes it stores, so these members read
        // fine as ZIP members; it is the zstd frame that says no.
        let mut cut = archive_with(&[(member.clone(), packed[..packed.len() - 4].to_vec())]);
        let err = PROOT.read(&mut cut).unwrap_err();
        assert!(format!("{err:#}").contains("bundled proot is damaged"));

        // Same size, other content: only the frame's checksum can tell.
        let other = b"static hacker ".repeat(4096);
        let (_, mut swapped) = PROOT.pack(true, &other).unwrap();
        let len = swapped.len();
        swapped[len - 4..].copy_from_slice(&packed[packed.len() - 4..]);
        let mut wrong = archive_with(&[(member, swapped)]);
        assert!(PROOT.read(&mut wrong).is_err());
    }

    #[test]
    fn rejects_file_without_trailer() {
        let mut cursor = Cursor::new(b"this is not an artifact".to_vec());
        assert!(read_manifest(&mut cursor).is_err());
    }
}
