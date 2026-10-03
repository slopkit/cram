use std::process::Command;

#[test]
fn bumps_patch_version_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(
        &manifest,
        r#"
[[app]]
name = "rig-runtime"
version = "1.2.3"
domain = "rig-runtime.slopkit.dev"
channels = ["stable"]
devenv = "."
bin = "bin/rig-runtime"
"#,
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["bump", "--config"])
        .arg(&manifest)
        .args(["rig-runtime", "patch"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(text.contains("version = \"1.2.4\""), "{text}");
}
