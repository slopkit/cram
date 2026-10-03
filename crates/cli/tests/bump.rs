use std::process::Command;

fn manifest_with(version: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("cram.toml");
    std::fs::write(
        &manifest,
        format!(
            r#"
[[app]]
name = "rig-runtime"
version = "{version}"
domain = "rig-runtime.slopkit.dev"
channels = ["stable"]
devenv = "."
bin = "bin/rig-runtime"
"#
        ),
    )
    .unwrap();
    (dir, manifest)
}

fn run_bump(manifest: &std::path::Path, part: &str) -> (String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["bump", "--config"])
        .arg(manifest)
        .args(["rig-runtime", part])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        std::fs::read_to_string(manifest).unwrap(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn bumps_patch_version_in_place() {
    let (_dir, manifest) = manifest_with("1.2.3");
    let (text, stderr) = run_bump(&manifest, "patch");
    assert!(text.contains("version = \"1.2.4\""), "{text}");
    assert!(!text.contains("1.2.3"), "{text}");
    assert!(stderr.contains("rig-runtime 1.2.3 -> 1.2.4"), "{stderr}");
}

#[test]
fn major_resets_minor_and_patch() {
    let (_dir, manifest) = manifest_with("1.2.3");
    let (text, stderr) = run_bump(&manifest, "major");
    assert!(text.contains("version = \"2.0.0\""), "{text}");
    assert!(!text.contains("1.2.3"), "{text}");
    assert!(stderr.contains("rig-runtime 1.2.3 -> 2.0.0"), "{stderr}");
}

#[test]
fn minor_resets_patch() {
    let (_dir, manifest) = manifest_with("1.2.3");
    let (text, stderr) = run_bump(&manifest, "minor");
    assert!(text.contains("version = \"1.3.0\""), "{text}");
    assert!(!text.contains("1.2.3"), "{text}");
    assert!(stderr.contains("rig-runtime 1.2.3 -> 1.3.0"), "{stderr}");
}

#[test]
fn rejects_version_with_more_than_three_components() {
    let (_dir, manifest) = manifest_with("1.2.3.4");
    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["bump", "--config"])
        .arg(&manifest)
        .args(["rig-runtime", "patch"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("more than three components"), "{err}");
    let text = std::fs::read_to_string(&manifest).unwrap();
    assert!(
        text.contains("version = \"1.2.3.4\""),
        "manifest was modified: {text}"
    );
}
