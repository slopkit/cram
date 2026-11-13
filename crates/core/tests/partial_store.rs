//! An interrupted first run leaves an empty or partial private store path with
//! no DB registration. Extraction must repair it instead of trusting it.
//!
//! Runs in its own test binary because `store::extract` reads
//! `CRAM_DATA_HOME` process-wide, like `extract.rs`.

use cram_core::{db, manifest::PayloadEntry, store};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;

fn nar_sri(nar: &[u8]) -> String {
    use base64::Engine as _;
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(Sha256::digest(nar))
    )
}

fn encode_nar(dir: &Path) -> Vec<u8> {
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
fn repairs_a_partial_store_path_that_was_never_registered() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());

    let pkg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(pkg.path().join("bin")).unwrap();
    std::fs::write(pkg.path().join("bin/tool"), b"#!/bin/sh\necho repaired\n").unwrap();
    let nar = encode_nar(pkg.path());

    let base = "cccccccccccccccccccccccccccccccc-partial-1.0";
    let member = format!("payload/{base}.nar.zst");
    let entry = PayloadEntry {
        path: format!("/nix/store/{base}"),
        nar_hash: nar_sri(&nar),
        nar_size: nar.len() as u64,
        member: member.clone(),
        references: Vec::new(),
    };
    let zip_bytes = zip_with(&member, &zstd::encode_all(&nar[..], 19).unwrap());

    // What a killed first run leaves behind: the target directory exists with
    // half the entries, and the store DB has no row for it.
    let target = store::store_dir().unwrap().join(base);
    std::fs::create_dir_all(target.join("bin")).unwrap();
    std::fs::write(target.join("stale"), b"from the interrupted run").unwrap();

    assert_eq!(store::extract(&zip_bytes, &[&entry]).unwrap(), 1);
    assert_eq!(
        std::fs::read_to_string(target.join("bin/tool")).unwrap(),
        "#!/bin/sh\necho repaired\n"
    );
    assert!(
        !target.join("stale").exists(),
        "the partial directory was merged into instead of replaced"
    );
    assert!(db::is_registered(&store::db_path().unwrap(), &entry.path, &entry.nar_hash).unwrap());

    // A completed path is left alone: the DB row, not bare existence, says so.
    assert_eq!(store::extract(&zip_bytes, &[&entry]).unwrap(), 0);
}
