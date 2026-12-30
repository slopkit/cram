//! When the launcher extracts the bundled `bwrap` and `proot`. Each case runs
//! the real `cram-runtime` on an artifact assembled here, with its own data
//! directory.

use cram_core::artifact;
use cram_core::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, Manifest, ServicesSpec, StoreSpec, SCHEMA_VERSION,
};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

/// An app with no payload whose binary is the host's shell, so it starts
/// without a store.
fn manifest(relocatable: bool, services: Option<&[&str]>) -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        name: "demo".into(),
        version: "1.0.0".into(),
        store: StoreSpec {
            universe: "standard".into(),
        },
        payload: Vec::new(),
        binary: BinarySpec {
            path: "/bin/sh".into(),
            argv: Vec::new(),
            cwd: None,
            relocatable,
        },
        services: services.map(|command| ServicesSpec {
            command: command.iter().map(|arg| arg.to_string()).collect(),
        }),
        env: Default::default(),
        compat: Compat {
            arch: std::env::consts::ARCH.into(),
            glibc_min: "2.17".into(),
        },
        fingerprint: fingerprint("demo", "1.0.0", &[]),
        gc: GcPolicy { max_age_days: 30 },
        licenses: Vec::new(),
        update: None,
    }
}

/// The launcher with `manifest` appended, and both mechanisms when asked.
fn artifact_bytes(manifest: &Manifest, with_mechanisms: bool) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(artifact::MANIFEST_MEMBER, stored)
        .unwrap();
    writer
        .write_all(&manifest.to_json_bytes_pretty().unwrap())
        .unwrap();
    if with_mechanisms {
        for member in [artifact::BWRAP.raw_member, artifact::PROOT.raw_member] {
            writer.start_file(member, stored).unwrap();
            writer.write_all(b"#!/bin/sh\nexit 1\n").unwrap();
        }
    }
    let zip = writer.finish().unwrap().into_inner();
    let launcher = std::fs::read(env!("CARGO_BIN_EXE_cram-runtime")).unwrap();
    artifact::assemble(&launcher, &zip)
}

/// Run the artifact with `args` and return the directory its mechanisms are
/// extracted to.
fn run(dir: &Path, bytes: &[u8], args: &[&str]) -> PathBuf {
    // One at a time: a test that forks while another still holds its artifact
    // open for writing makes that artifact "text file busy" to execute.
    static SPAWN: Mutex<()> = Mutex::new(());
    let _guard = SPAWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let app = dir.join("demo");
    std::fs::write(&app, bytes).unwrap();
    std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
    let data = dir.join("data");
    let output = Command::new(&app)
        .args(args)
        .env("XDG_DATA_HOME", &data)
        .env("HOME", dir)
        // The host's store, with nothing to bind: the app runs directly.
        .env("CRAM_SYSTEM_STORE", "1")
        .env("CRAM_GC_OFF", "1")
        .env_remove("CRAM_DATA_HOME")
        .env_remove("CRAM_PRIVATE_STORE")
        .env_remove("CRAM_MECHANISM")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    data.join("cram/bin")
}

#[test]
fn a_relocatable_app_runs_without_mechanisms_in_its_artifact() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = artifact_bytes(&manifest(true, None), false);
    let bin = run(dir.path(), &bytes, &["-c", "exit 0"]);
    assert!(!bin.exists());
}

#[test]
fn a_relocatable_app_leaves_bundled_mechanisms_in_the_artifact() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = artifact_bytes(&manifest(true, None), true);
    let bin = run(dir.path(), &bytes, &["-c", "exit 0"]);
    assert!(!bin.exists());
}

#[test]
fn the_process_manager_of_a_relocatable_app_gets_the_mechanisms() {
    let dir = tempfile::tempdir().unwrap();
    let services = ["/bin/sh", "-c", "exit 0"];
    let bytes = artifact_bytes(&manifest(true, Some(&services)), true);
    let bin = run(dir.path(), &bytes, &["services"]);
    assert!(bin.join("bwrap").is_file());
    assert!(bin.join("proot").is_file());
}

#[test]
fn an_app_that_runs_under_a_mechanism_extracts_them() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = artifact_bytes(&manifest(false, None), true);
    let bin = run(dir.path(), &bytes, &["-c", "exit 0"]);
    assert!(bin.join("bwrap").is_file());
    assert!(bin.join("proot").is_file());
}
