//! Integration test for private-store extraction, hash checking, and DB
//! registration. Runs in its own process so the `CRAM_DATA_HOME` override
//! cannot race with other tests.

use cram_core::{manifest::PayloadEntry, store};
use sha2::{Digest, Sha256};
use std::io::Write;

fn nar_sri(nar: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(nar))
    )
}

fn encode_nar(dir: &std::path::Path) -> Vec<u8> {
    let mut encoder = nix_nar::Encoder::new(dir).unwrap();
    let mut nar = Vec::new();
    std::io::copy(&mut encoder, &mut nar).unwrap();
    nar
}

fn zip_with(member: &str, compressed: &[u8]) -> Vec<u8> {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    writer
        .start_file(
            member,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
    writer.write_all(compressed).unwrap();
    writer.finish().unwrap().into_inner()
}

#[test]
fn extracts_and_rejects_tampered_payloads() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());

    // --- happy path -------------------------------------------------------
    let pkg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg.path().join("bin")).unwrap();
    std::fs::write(pkg.path().join("bin/tool"), b"#!/bin/sh\necho private\n").unwrap();
    let nar = encode_nar(pkg.path());
    let compressed = zstd::encode_all(&nar[..], 19).unwrap();

    let base = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-private-1.0";
    let member = format!("payload/{base}.nar.zst");
    let zip_bytes = zip_with(&member, &compressed);

    let entry = PayloadEntry {
        path: format!("/nix/store/{base}"),
        nar_hash: nar_sri(&nar),
        nar_size: nar.len() as u64,
        member: member.clone(),
        references: Vec::new(),
    };
    assert_eq!(store::extract(&zip_bytes, &[&entry]).unwrap(), 1);

    let extracted = store::store_dir().unwrap().join(base).join("bin/tool");
    assert!(extracted.exists(), "extracted file missing: {extracted:?}");
    let db = store::db_path().unwrap();
    assert!(db.exists(), "store DB missing: {db:?}");
    assert!(cram_core::db::schema_file_matches(&db).unwrap());

    // --- a NAR that does not match its declared hash must be rejected ------
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("evil"), b"tampered").unwrap();
    let other_nar = encode_nar(other.path());
    let base2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb-evil-1.0";
    let member2 = format!("payload/{base2}.nar.zst");
    let tampered = PayloadEntry {
        path: format!("/nix/store/{base2}"),
        nar_hash: nar_sri(&nar), // hash of a *different* NAR
        nar_size: other_nar.len() as u64,
        member: member2.clone(),
        references: Vec::new(),
    };
    let zip2 = zip_with(&member2, &zstd::encode_all(&other_nar[..], 19).unwrap());
    assert!(
        store::extract(&zip2, &[&tampered]).is_err(),
        "tampered NAR should fail extraction"
    );
}
