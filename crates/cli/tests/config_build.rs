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
fn config_conflicts_with_flake() {
    let out = cram()
        .args([
            "build",
            "--config",
            "cram.toml",
            "--flake",
            "nixpkgs#hello",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot be used with"), "{err}");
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
    assert!(err.contains("no app matched"), "{err}");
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
