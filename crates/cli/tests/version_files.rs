//! `cram bump` with `version_files`, and `cram version check`, on a temp tree
//! shaped like a Rust + npm + Nix product.

use std::path::Path;
use std::process::{Command, Output};

const MANIFEST: &str = r#"# keep in step with the crates
[[app]]
name = "hunt"
version = "0.1.0"
domain = "hunt.example"
channels = ["stable"]
flake = ".#hunt"
bin = "bin/hunt"
version_files = [
  "Cargo.lock",
  "crates/*/Cargo.toml",
  "packages/hunt/package.json",
  "packages/hunt/package-lock.json",
  "nix/package.nix",
]
"#;

const FILES: &[(&str, &str)] = &[
    ("cram.toml", MANIFEST),
    (
        "crates/core/Cargo.toml",
        "[package]\nname = \"hunt-core\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"0.1.0\"\n",
    ),
    (
        "crates/cli/Cargo.toml",
        "[package]\nname = \"hunt-cli\"\nversion = \"0.1.0\"\n\n[dependencies]\nhunt-core = { version = \"0.1.0\", path = \"../core\" }\n",
    ),
    (
        "Cargo.lock",
        "version = 4\n\n[[package]]\nname = \"hunt-cli\"\nversion = \"0.1.0\"\ndependencies = [\n \"hunt-core\",\n \"serde\",\n]\n\n[[package]]\nname = \"hunt-core\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde\"\nversion = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"00\"\n",
    ),
    (
        "packages/hunt/package.json",
        "{\n  \"name\": \"hunt\",\n  \"version\": \"0.1.0\"\n}\n",
    ),
    (
        "packages/hunt/package-lock.json",
        "{\n  \"name\": \"hunt\",\n  \"version\": \"0.1.0\",\n  \"lockfileVersion\": 3,\n  \"packages\": {\n    \"\": {\n      \"name\": \"hunt\",\n      \"version\": \"0.1.0\"\n    },\n    \"node_modules/dep\": {\n      \"version\": \"0.1.0\"\n    }\n  }\n}\n",
    ),
    (
        "nix/package.nix",
        "{ rustPlatform }:\nrustPlatform.buildRustPackage {\n  pname = \"hunt\";\n  version = \"0.1.0\";\n}\n",
    ),
];

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, content) in FILES {
        let p = dir.path().join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }
    dir
}

fn bump(dir: &Path, part: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["bump", "--config"])
        .arg(dir.join("cram.toml"))
        .args(["hunt", part])
        .output()
        .unwrap()
}

fn check(dir: &Path, expect: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cram"));
    cmd.args(["version", "check", "--config"])
        .arg(dir.join("cram.toml"))
        .arg("hunt");
    if let Some(expect) = expect {
        cmd.args(["--expect", expect]);
    }
    cmd.output().unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn read(dir: &Path, rel: &str) -> String {
    std::fs::read_to_string(dir.join(rel)).unwrap()
}

#[test]
fn bump_rewrites_every_version_file_and_check_agrees() {
    let dir = tree();
    let d = dir.path();
    assert!(check(d, Some("0.1.0")).status.success());

    let out = bump(d, "minor");
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("hunt 0.1.0 -> 0.2.0"),
        "{}",
        stderr(&out)
    );

    // Exactly the version lines changed, nothing else.
    for (path, original) in FILES {
        let now = read(d, path);
        match *path {
            "Cargo.lock" => {
                assert_eq!(now.matches("0.2.0").count(), 2, "{now}");
                assert!(now.contains("name = \"serde\"\nversion = \"0.1.0\"\nsource"));
            }
            "packages/hunt/package-lock.json" => {
                assert_eq!(now.matches("0.2.0").count(), 2, "{now}");
                assert!(now.contains("\"node_modules/dep\": {\n      \"version\": \"0.1.0\""));
            }
            "crates/core/Cargo.toml" => {
                assert_eq!(
                    now,
                    original.replacen("version = \"0.1.0\"", "version = \"0.2.0\"", 1)
                );
            }
            _ => assert_eq!(now, original.replace("0.1.0", "0.2.0"), "{path}"),
        }
    }
    assert!(read(d, "crates/cli/Cargo.toml").contains("{ version = \"0.2.0\", path"));

    for expect in ["0.2.0", "v0.2.0", "hunt-v0.2.0"] {
        let out = check(d, Some(expect));
        assert!(out.status.success(), "{expect}: {}", stderr(&out));
    }
    assert!(check(d, None).status.success());
}

#[test]
fn bump_changes_nothing_when_one_file_lacks_the_current_version() {
    let dir = tree();
    let d = dir.path();
    std::fs::write(d.join("nix/package.nix"), "version = \"0.0.9\";\n").unwrap();
    let before: Vec<String> = FILES.iter().map(|(p, _)| read(d, p)).collect();

    let out = bump(d, "patch");
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("nix/package.nix: no occurrence of version 0.1.0"),
        "{err}"
    );
    assert!(err.contains("nothing was written"), "{err}");

    let after: Vec<String> = FILES.iter().map(|(p, _)| read(d, p)).collect();
    assert_eq!(before, after);
}

#[test]
fn bump_fails_on_a_glob_that_matches_nothing() {
    let dir = tree();
    let d = dir.path();
    let manifest = read(d, "cram.toml").replace("\"nix/package.nix\"", "\"nix/*.missing\"");
    std::fs::write(d.join("cram.toml"), manifest).unwrap();
    let out = bump(d, "patch");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("matches no file"), "{}", stderr(&out));
    assert!(read(d, "cram.toml").contains("version = \"0.1.0\""));
}

#[test]
fn version_check_names_every_drifted_file_and_exits_non_zero() {
    let dir = tree();
    let d = dir.path();
    std::fs::write(d.join("nix/package.nix"), "version = \"0.3.0\";\n").unwrap();
    std::fs::write(
        d.join("packages/hunt/package.json"),
        "{ \"version\": \"0.0.1\" }",
    )
    .unwrap();

    let out = check(d, None);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("nix/package.nix"), "{err}");
    assert!(err.contains("packages/hunt/package.json"), "{err}");
    assert!(!err.contains("Cargo.lock"), "{err}");
    assert!(
        err.contains("2 file(s) disagree with version 0.1.0"),
        "{err}"
    );
}

#[test]
fn version_check_expect_compares_cram_toml_too() {
    let dir = tree();
    let out = check(dir.path(), Some("hunt-v0.2.0"));
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("cram.toml") && err.contains("expected 0.2.0"),
        "{err}"
    );
    // Every version file also disagrees with the expectation.
    assert!(err.contains("Cargo.lock"), "{err}");

    let out = check(dir.path(), Some("not-a-tag"));
    assert!(!out.status.success());
    assert!(stderr(&out).contains("not a version"), "{}", stderr(&out));
}

#[test]
fn version_check_without_version_files_checks_cram_toml_only() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("cram.toml"),
        MANIFEST.split("version_files").next().unwrap(),
    )
    .unwrap();
    assert!(check(dir.path(), Some("0.1.0")).status.success());
    assert!(!check(dir.path(), Some("0.1.1")).status.success());
}
