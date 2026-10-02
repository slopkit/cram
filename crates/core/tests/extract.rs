//! Integration test for private-store extraction and store DB registration.
//!
//! Runs in its own process so the `CRAM_DATA_HOME` override cannot
//! race with other tests.

use cram_core::{manifest::PayloadEntry, store};
use std::io::Write;

fn sri(bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

#[test]
fn extracts_nar_into_private_store_and_registers_db() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());

    // Build a fake package tree.
    let pkg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg.path().join("bin")).unwrap();
    let mut tool = std::fs::File::create(pkg.path().join("bin/tool")).unwrap();
    tool.write_all(b"#!/bin/sh\necho private\n").unwrap();
    drop(tool);

    // Encode it as a NAR and compress it.
    let mut encoder = nix_nar::Encoder::new(pkg.path()).unwrap();
    let mut nar = Vec::new();
    std::io::copy(&mut encoder, &mut nar).unwrap();
    let compressed = zstd::encode_all(&nar[..], 19).unwrap();

    // Put it in a ZIP as the artifact payload would.
    let base = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa-private-1.0";
    let member = format!("payload/{base}.nar.zst");
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    writer
        .start_file(
            member.clone(),
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
    writer.write_all(&compressed).unwrap();
    let zip_bytes = writer.finish().unwrap().into_inner();

    let entry = PayloadEntry {
        path: format!("/nix/store/{base}"),
        nar_hash: sri(&[3u8; 32]),
        nar_size: nar.len() as u64,
        member,
        references: Vec::new(),
    };

    let count = store::extract(&zip_bytes, &[&entry]).unwrap();
    assert_eq!(count, 1);

    let extracted = store::store_dir().unwrap().join(base).join("bin/tool");
    assert!(extracted.exists(), "extracted file missing: {extracted:?}");

    let db = store::db_path().unwrap();
    assert!(db.exists(), "store DB missing: {db:?}");
    assert!(cram_core::db::schema_file_matches(&db).unwrap());
}
