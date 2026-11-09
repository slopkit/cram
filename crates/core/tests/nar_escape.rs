//! Extraction must refuse a NAR that plants a symlink and then writes an entry
//! through it, so nothing lands outside the destination.
//!
//! Runs in its own test binary because `store::extract` reads `CRAM_DATA_HOME`
//! process-wide, like `extract.rs`; a second function in that binary would race
//! on the variable.

use cram_core::{manifest::PayloadEntry, store};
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

/// Append a NAR string: the byte length as a 64-bit little-endian integer, the
/// bytes, then zero padding to a multiple of 8 bytes.
fn put_str(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
    out.resize(out.len() + (8 - bytes.len() % 8) % 8, 0);
}

/// A NAR whose top-level directory holds a symlink to `outside` followed by a
/// regular file named as a child of that symlink. A decoder that resolves
/// entry parents through the link writes the file outside the destination.
///
/// Hand-built because `Encoder` cannot emit the slash in `link/child`; that
/// name is the attack, so there is no filesystem to encode it from.
fn symlink_escape_nar(outside: &Path) -> Vec<u8> {
    let outside = outside.to_str().unwrap();
    let mut nar = Vec::new();
    put_str(&mut nar, b"nix-archive-1");
    put_str(&mut nar, b"(");
    put_str(&mut nar, b"type");
    put_str(&mut nar, b"directory");

    put_str(&mut nar, b"entry");
    put_str(&mut nar, b"(");
    put_str(&mut nar, b"name");
    put_str(&mut nar, b"link");
    put_str(&mut nar, b"node");
    put_str(&mut nar, b"(");
    put_str(&mut nar, b"type");
    put_str(&mut nar, b"symlink");
    put_str(&mut nar, b"target");
    put_str(&mut nar, outside.as_bytes());
    put_str(&mut nar, b")");
    put_str(&mut nar, b")");

    put_str(&mut nar, b"entry");
    put_str(&mut nar, b"(");
    put_str(&mut nar, b"name");
    put_str(&mut nar, b"link/child");
    put_str(&mut nar, b"node");
    put_str(&mut nar, b"(");
    put_str(&mut nar, b"type");
    put_str(&mut nar, b"regular");
    put_str(&mut nar, b"contents");
    put_str(&mut nar, b"pwned");
    put_str(&mut nar, b")");
    put_str(&mut nar, b")");

    put_str(&mut nar, b")");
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

fn dir_entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn extraction_refuses_a_nar_that_writes_through_a_symlink() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());

    let outside = tempfile::tempdir().unwrap();
    let nar = symlink_escape_nar(outside.path());
    let base = "cccccccccccccccccccccccccccccccc-escape-1.0";
    let member = format!("payload/{base}.nar.zst");
    let zip_bytes = zip_with(&member, &zstd::encode_all(&nar[..], 19).unwrap());
    let entry = PayloadEntry {
        path: format!("/nix/store/{base}"),
        nar_hash: nar_sri(&nar),
        nar_size: nar.len() as u64,
        member,
        references: Vec::new(),
    };

    match store::extract(&zip_bytes, &[&entry]) {
        Ok(extracted) => panic!(
            "extraction accepted a NAR that writes through a symlink \
             (extracted {extracted} paths); files outside the destination: {:?}",
            dir_entries(outside.path())
        ),
        Err(err) => {
            let chain = format!("{err:#}");
            let escaped = dir_entries(outside.path());
            assert!(
                escaped.is_empty(),
                "extraction wrote outside the destination: {escaped:?}"
            );
            assert!(
                chain.contains("outside"),
                "rejected for the wrong reason: {chain}"
            );
        }
    }
}
