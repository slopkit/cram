//! When the launcher extracts the bundled `bwrap` and `proot`. Each case runs
//! the real `cram-runtime` on an artifact assembled here, with its own data
//! directory. And what a signal to the launcher does under a real one.

use cram_core::artifact;
use cram_core::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, Manifest, ServicesSpec, StoreSpec, SCHEMA_VERSION,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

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

/// One at a time: a test that forks while another still holds its artifact
/// open for writing makes that artifact "text file busy" to execute.
fn spawn_guard() -> MutexGuard<'static, ()> {
    static SPAWN: Mutex<()> = Mutex::new(());
    SPAWN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run the artifact with `args` and return the directory its mechanisms are
/// extracted to.
fn run(dir: &Path, bytes: &[u8], args: &[&str]) -> PathBuf {
    let _guard = spawn_guard();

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

/// Whether the host has the mechanism and lets it work.
fn usable(mechanism: &str) -> bool {
    let args: &[&str] = match mechanism {
        "bwrap" => &["--dev-bind", "/", "/", "/bin/sh", "-c", "true"],
        _ => &["-r", "/", "/bin/sh", "-c", "true"],
    };
    let _guard = spawn_guard();
    Command::new(mechanism)
        .args(args)
        .status()
        .is_ok_and(|status| status.success())
}

/// Start `script` under each mechanism of this host, in a process group of its
/// own, and once it printed `ready` hand it to `check` with the rest of its output.
fn under_each_mechanism(
    script: &str,
    check: impl Fn(&str, Child, BufReader<std::process::ChildStdout>),
) {
    let bytes = artifact_bytes(&manifest(false, None), true);
    for mechanism in ["bwrap", "proot"] {
        if !usable(mechanism) {
            eprintln!("skipping {mechanism}: not usable here");
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let app = dir.path().join("demo");
        let mut child = {
            let _guard = spawn_guard();
            std::fs::write(&app, &bytes).unwrap();
            std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
            Command::new(&app)
                .args(["-c", script])
                .env("XDG_DATA_HOME", dir.path().join("data"))
                .env("HOME", dir.path())
                .env("CRAM_GC_OFF", "1")
                .env("CRAM_MECHANISM", mechanism)
                .env_remove("CRAM_DATA_HOME")
                .env_remove("CRAM_PRIVATE_STORE")
                .env_remove("CRAM_SYSTEM_STORE")
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        assert_eq!(line, "ready\n", "{mechanism}");
        check(mechanism, child, output);
    }
}

/// `target` is a pid, or a process group when negative.
fn kill(signal: i32, target: i32) {
    // SAFETY: takes no pointers.
    assert_eq!(unsafe { libc::kill(target, signal) }, 0);
}

/// Reads until the app is gone too: it holds the other end of the pipe.
fn rest(mut output: BufReader<std::process::ChildStdout>) -> String {
    let mut text = String::new();
    output.read_to_string(&mut text).unwrap();
    text
}

#[test]
fn a_signal_reaches_the_app_and_its_exit_code_comes_back() {
    let script = "trap 'echo stopped; exit 7' TERM; echo ready; while :; do sleep 0.01; done";
    under_each_mechanism(script, |mechanism, mut child, output| {
        kill(libc::SIGTERM, child.id() as i32);
        assert_eq!(rest(output), "stopped\n", "{mechanism}");
        assert_eq!(child.wait().unwrap().code(), Some(7), "{mechanism}");
    });
}

#[test]
fn an_app_without_a_handler_dies_of_the_signal() {
    let script = "echo ready; exec sleep 60";
    under_each_mechanism(script, |mechanism, mut child, output| {
        kill(libc::SIGTERM, child.id() as i32);
        assert_eq!(rest(output), "", "{mechanism}");
        // proot's own code for an app that a signal ended is 255.
        let code = if mechanism == "bwrap" { 128 + 15 } else { 255 };
        assert_eq!(child.wait().unwrap().code(), Some(code), "{mechanism}");
    });
}

/// proot survives a signal to the group, so there the app can get it twice.
#[test]
fn a_signal_to_the_group_reaches_the_app_once_and_the_launcher_waits_for_it() {
    let script = "trap 'echo got' INT; echo ready; i=0; \
        while [ $i -lt 50 ]; do sleep 0.01; i=$((i+1)); done; exit 5";
    under_each_mechanism(script, |mechanism, mut child, output| {
        kill(libc::SIGINT, -(child.id() as i32));
        let text = rest(output);
        if mechanism == "bwrap" {
            assert_eq!(text, "got\n");
        } else {
            assert!(text.starts_with("got\n"), "{text}");
        }
        assert_eq!(child.wait().unwrap().code(), Some(5), "{mechanism}");
    });
}
