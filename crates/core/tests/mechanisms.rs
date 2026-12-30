//! Integration test for extracting the bundled mechanisms. Runs in its own
//! process so the `CRAM_DATA_HOME` override cannot race with other tests.

use cram_core::{artifact, store};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn write_artifact(dir: &Path, name: &str, members: &[(String, Vec<u8>)]) -> PathBuf {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (member, bytes) in members {
        writer.start_file(member.as_str(), stored).unwrap();
        writer.write_all(bytes).unwrap();
    }
    let zip = writer.finish().unwrap().into_inner();
    let path = dir.join(name);
    std::fs::write(&path, artifact::assemble(b"#!fake-launcher\n", &zip)).unwrap();
    path
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn extracts_compressed_and_raw_mechanisms_and_refuses_a_damaged_one() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());
    let bin = store::bin_dir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let bwrap = b"bwrap binary ".repeat(2048);
    let proot = b"proot binary ".repeat(8192);

    // --- what `cram build` writes today: both compressed -------------------
    let packed = write_artifact(
        work.path(),
        "packed",
        &[
            artifact::BWRAP.pack(true, &bwrap).unwrap(),
            artifact::PROOT.pack(true, &proot).unwrap(),
        ],
    );
    store::ensure_mechanisms(&packed).unwrap();
    assert_eq!(std::fs::read(bin.join("bwrap")).unwrap(), bwrap);
    assert_eq!(std::fs::read(bin.join("proot")).unwrap(), proot);
    let mode = std::fs::metadata(bin.join("proot")).unwrap().permissions();
    assert_eq!(mode.mode() & 0o777, 0o755);
    // No staging file stays behind.
    assert_eq!(file_names(&bin), ["bwrap", "proot"]);

    // --- an artifact from an older cram: raw members -----------------------
    std::fs::remove_dir_all(&bin).unwrap();
    let raw = write_artifact(
        work.path(),
        "raw",
        &[
            ("mechanism/bwrap".to_string(), bwrap.clone()),
            ("mechanism/proot".to_string(), proot.clone()),
        ],
    );
    store::ensure_mechanisms(&raw).unwrap();
    assert_eq!(std::fs::read(bin.join("bwrap")).unwrap(), bwrap);
    assert_eq!(std::fs::read(bin.join("proot")).unwrap(), proot);

    // --- a damaged member is an error, and nothing is installed ------------
    std::fs::remove_dir_all(&bin).unwrap();
    let (member, mut compressed) = artifact::PROOT.pack(true, &proot).unwrap();
    compressed.truncate(compressed.len() / 2);
    let damaged = write_artifact(work.path(), "damaged", &[(member, compressed)]);
    let err = store::ensure_mechanisms(&damaged).unwrap_err();
    assert!(format!("{err:#}").contains("bundled proot is damaged"));
    assert!(!bin.join("proot").exists());

    // --- an artifact without mechanisms extracts nothing -------------------
    let bare = write_artifact(
        work.path(),
        "bare",
        &[("manifest.json".into(), b"{}".to_vec())],
    );
    store::ensure_mechanisms(&bare).unwrap();
    assert!(!bin.exists() || file_names(&bin).is_empty());
}
