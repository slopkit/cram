//! Artifact integrity checks shared by `cram verify` and `app update`.
//!
//! Both paths must agree on what makes an artifact trustworthy: the manifest
//! fingerprint covers the payload it ships, and every embedded NAR matches its
//! declared hash. Keeping the checks here means a change to either lands once.
//!
//! Authenticity (minisign) stays with the caller: `cram verify` checks against
//! every `--pubkey` it was handed, while `update` checks the single key the
//! manifest pins.

use crate::artifact;
use crate::manifest::{self, Manifest};
use crate::store;
use anyhow::{anyhow, bail, Result};
use std::io::{Read, Seek};

/// Recompute the manifest fingerprint, compare it with the one the manifest
/// carries, then verify every embedded NAR against its declared hash.
///
/// Returns the recomputed fingerprint, which callers use to verify minisign
/// signatures over it.
pub fn integrity<R: Read + Seek>(manifest: &Manifest, reader: &mut R) -> Result<String> {
    let recomputed = manifest::fingerprint(&manifest.name, &manifest.version, &manifest.payload);
    if recomputed != manifest.fingerprint {
        bail!("fingerprint mismatch: artifact payload does not match its fingerprint");
    }
    let zip_bytes = artifact::read_zip_bytes(reader)?;
    let entries: Vec<&manifest::PayloadEntry> = manifest.payload.iter().collect();
    store::verify_payload(&zip_bytes, &entries)
        .map_err(|err| anyhow!("payload integrity check failed: {err}"))?;
    Ok(recomputed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{BinarySpec, Compat, GcPolicy, PayloadEntry, StoreSpec, SCHEMA_VERSION};
    use std::io::{Cursor, Write};

    fn manifest(payload: Vec<PayloadEntry>, fingerprint: String) -> Manifest {
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: "demo".into(),
            version: "1.0.0".into(),
            store: StoreSpec {
                universe: "standard".into(),
            },
            payload,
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
            fingerprint,
            gc: GcPolicy { max_age_days: 30 },
            licenses: Vec::new(),
            update: None,
            signatures: Vec::new(),
            signers: Vec::new(),
        }
    }

    fn artifact_with(manifest: &Manifest, member: &str, bytes: &[u8]) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .start_file(artifact::MANIFEST_MEMBER, stored)
            .unwrap();
        writer
            .write_all(&manifest.to_json_bytes_pretty().unwrap())
            .unwrap();
        if !member.is_empty() {
            writer.start_file(member, stored).unwrap();
            writer.write_all(bytes).unwrap();
        }
        artifact::assemble(b"#!fake-launcher\n", &writer.finish().unwrap().into_inner())
    }

    #[test]
    fn accepts_a_matching_fingerprint_and_empty_payload() {
        let payload = Vec::new();
        let fingerprint = manifest::fingerprint("demo", "1.0.0", &payload);
        let manifest = manifest(payload, fingerprint.clone());
        let bytes = artifact_with(&manifest, "", b"");
        assert_eq!(
            integrity(&manifest, &mut Cursor::new(bytes)).unwrap(),
            fingerprint
        );
    }

    #[test]
    fn rejects_a_nar_that_does_not_match_its_declared_hash() {
        let member = "payload/aaa-a.nar.zst";
        let payload = vec![PayloadEntry {
            path: "/nix/store/aaa-a".into(),
            nar_hash: "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            nar_size: 0,
            member: member.into(),
            references: Vec::new(),
        }];
        // The fingerprint covers the declared (wrong) hash, so only the NAR
        // hash comparison stands between these bytes and acceptance.
        let fingerprint = manifest::fingerprint("demo", "1.0.0", &payload);
        let manifest = manifest(payload, fingerprint);
        let compressed = zstd::encode_all(&b"these are not the bytes"[..], 3).unwrap();
        let bytes = artifact_with(&manifest, member, &compressed);
        let err = integrity(&manifest, &mut Cursor::new(bytes))
            .unwrap_err()
            .to_string();
        assert!(err.contains("payload hash mismatch"), "{err}");
    }

    #[test]
    fn rejects_a_fingerprint_that_does_not_cover_the_payload() {
        let payload = vec![PayloadEntry {
            path: "/nix/store/aaa-a".into(),
            nar_hash: "sha256-x".into(),
            nar_size: 1,
            member: "payload/aaa-a.nar.zst".into(),
            references: Vec::new(),
        }];
        let manifest = manifest(payload, "sha256:not-the-payload".into());
        let bytes = artifact_with(&manifest, "payload/aaa-a.nar.zst", b"");
        let err = integrity(&manifest, &mut Cursor::new(bytes))
            .unwrap_err()
            .to_string();
        assert!(err.contains("fingerprint mismatch"), "{err}");
    }
}
