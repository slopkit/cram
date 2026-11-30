//! `cram dev --once` failure behavior. The success path needs Nix to realize a
//! flake, so it is exercised by hand; a build that cannot succeed (a flake
//! that does not exist) fails the same way with or without Nix.

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

#[test]
fn failed_build_unpublishes_and_leaves_a_loud_shim() {
    let dir = tempfile::tempdir().unwrap();
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::write(
        proj.join("cram.toml"),
        r#"
[[app]]
name = "demo"
version = "0.5.0"
domain = "demo.example"
channels = ["stable"]
flake = "path:/nonexistent-cram-dev-test"
bin = "bin/demo"
"#,
    )
    .unwrap();
    git(&proj, &["init", "--quiet"]);
    git(&proj, &["add", "-A"]);
    git(&proj, &["commit", "--quiet", "-m", "init"]);

    let home = dir.path().join("home");
    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["dev", "--once"])
        .current_dir(&proj)
        .env("CRAM_DEV_HOME", &home)
        .output()
        .unwrap();
    assert!(!out.status.success(), "--once must report the failure");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("FAILED"), "{err}");

    let app = home.join("apps/demo");
    assert!(app.join("failed").is_file());
    assert!(app.join("build.log").is_file());
    assert!(!app.join("target/.well-known/cram/channels/dev").exists());
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(app.join("status.json")).unwrap()).unwrap();
    assert_eq!(status["state"], "failed");
    assert_eq!(status["version"], "0.5.0-dev.1");

    // The shim is present and refuses to run, pointing at the log.
    let shim = home.join("bin/demo");
    let run = Command::new(&shim).output().unwrap();
    assert_eq!(run.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&run.stderr).contains("build.log"));

    // The dev keypair exists and survives for the next run.
    assert!(home.join("keys/dev.sec").is_file());
    assert!(home.join("keys/dev.pub").is_file());
}
