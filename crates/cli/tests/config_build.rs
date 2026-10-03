//! Planning-level checks for `cram build --config`. The full pack pipeline needs
//! Nix, so these exercise argument wiring and early errors only.

use std::process::Command;

const ONE_APP: &str = r#"
[[app]]
name = "hello"
version = "0.0.1"
domain = "hello.example"
channels = ["stable"]
devenv = "."
bin = "bin/hello"
"#;

fn cram() -> Command {
    Command::new(env!("CARGO_BIN_EXE_cram"))
}

#[test]
fn app_requires_config() {
    let out = cram().args(["build", "--app", "hello"]).output().unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("--config"), "{err}");
}

#[test]
fn config_conflicts_with_source_identity_and_update_flags() {
    let cases: &[&[&str]] = &[
        &["--flake", "nixpkgs#hello"],
        &["--devenv", "."],
        &["--sign", "/tmp/key"],
        &["--update-url", "file:///tmp/up"],
        &["--bin", "bin/x"],
        &["--name", "x"],
        &["--version", "9.9.9"],
    ];
    for extra in cases {
        let mut cmd = cram();
        cmd.args(["build", "--config", "cram.toml", "-o", "out"]);
        cmd.args(*extra);
        let out = cmd.output().unwrap();
        assert!(!out.status.success(), "{extra:?} was accepted");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("cannot be used with"), "{extra:?}: {err}");
    }
}

#[test]
fn unknown_app_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(&manifest, ONE_APP).unwrap();

    let out = cram()
        .args(["build", "--config"])
        .arg(&manifest)
        .args(["--app", "nope", "-o"])
        .arg(dir.path().join("hello"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no app named `nope`"), "{err}");
}

#[test]
fn all_apps_rejects_shared_sidecar() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(&manifest, ONE_APP).unwrap();

    let out = cram()
        .args(["build", "--config"])
        .arg(&manifest)
        .args(["-o"])
        .arg(dir.path().join("out"))
        .args(["--sbom", "sbom.json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("pass --app"), "{err}");
}

#[test]
fn missing_sign_key_env_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(
        &manifest,
        format!("[project]\nsign_key = \"CRAM_TEST_MISSING_SIGN_KEY\"\n{ONE_APP}"),
    )
    .unwrap();

    let out = cram()
        .env_remove("CRAM_TEST_MISSING_SIGN_KEY")
        .args(["build", "--config"])
        .arg(&manifest)
        .args(["--app", "hello", "-o"])
        .arg(dir.path().join("hello"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("sign_key env var"), "{err}");
}
