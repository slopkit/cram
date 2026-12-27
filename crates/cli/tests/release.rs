//! `cram release` / `cram promote` against the `local-dir` and `gitlab`
//! targets, using prebuilt artifacts (the pack pipeline needs Nix). The gitlab
//! target shells out to `curl` and `git`; `curl` is replaced by a recording
//! stub and the website project is a local bare repository.

use cram_core::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, Manifest, StoreSpec, SCHEMA_VERSION,
};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CONFIG: &str = r#"
[project]
website_optional = false

[[app]]
name = "demo"
version = "0.5.0"
domain = "demo.example"
channels = ["stable", "beta"]
flake = ".#demo"
bin = "bin/demo"
"#;

fn manifest(version: &str) -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        name: "demo".into(),
        version: version.into(),
        store: StoreSpec {
            universe: "standard".into(),
        },
        payload: Vec::new(),
        binary: BinarySpec {
            path: "/nix/store/x/bin/x".into(),
            argv: Vec::new(),
            cwd: None,
            relocatable: false,
        },
        services: None,
        env: Default::default(),
        compat: Compat {
            arch: "x86_64".into(),
            glibc_min: "2.17".into(),
        },
        fingerprint: fingerprint("demo", version, &[]),
        gc: GcPolicy { max_age_days: 30 },
        licenses: Vec::new(),
        update: None,
    }
}

fn write_artifact(path: &Path, version: &str) {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(
            cram_core::artifact::MANIFEST_MEMBER,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
    writer
        .write_all(&manifest(version).to_json_bytes_pretty().unwrap())
        .unwrap();
    let zip = writer.finish().unwrap().into_inner();
    std::fs::write(
        path,
        cram_core::artifact::assemble(b"#!fake-launcher\n", &zip),
    )
    .unwrap();
}

fn cram(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cram"));
    cmd.args(args).current_dir(dir);
    for var in [
        "CI_COMMIT_TAG",
        "CI_API_V4_URL",
        "CI_PROJECT_ID",
        "CI_SERVER_HOST",
        "CI_JOB_TOKEN",
        "CRAM_GITLAB_TOKEN",
        "CRAM_RELEASE_TARGET",
        "CRAM_RELEASE_DIR",
        "CRAM_RELEASE_URL",
        "CRAM_WEBSITE_PROJECT",
        "CRAM_WEBSITE_TOKEN",
        "CRAM_WEBSITE_URL",
        "CRAM_WEBSITE_OPTIONAL",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn project() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("cram.toml"), CONFIG).unwrap();
    let artifact = dir.path().join("built");
    write_artifact(&artifact, "0.5.0-dev.1");
    (dir, artifact)
}

#[test]
fn local_dir_release_and_promote() {
    let (dir, artifact) = project();
    let root = dir.path().join("root");
    let out = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--target",
            "local-dir",
            "--dir",
            root.to_str().unwrap(),
            "--artifact",
            artifact.to_str().unwrap(),
            "--channel",
            "dev",
        ],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    // No URL configured: the pointers are the artifact itself.
    let bytes = std::fs::read(&artifact).unwrap();
    assert_eq!(
        std::fs::read(root.join(".well-known/cram/channels/dev")).unwrap(),
        bytes
    );
    assert_eq!(
        std::fs::read(root.join(".well-known/cram/versions/0.5.0-dev.1")).unwrap(),
        bytes
    );

    // Promote moves another channel to the same release, via env config.
    let out = cram(
        dir.path(),
        &["promote", "--app", "demo", "--version", "0.5.0-dev.1"],
    )
    .env("CRAM_RELEASE_TARGET", "local-dir")
    .env("CRAM_RELEASE_DIR", &root)
    .env("CRAM_RELEASE_URL", "http://127.0.0.1:1")
    .output()
    .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(root.join(".well-known/cram/channels/stable")).unwrap(),
        "http://127.0.0.1:1/artifacts/demo/0.5.0-dev.1/demo-linux-amd64"
    );
}

/// An SSH key pair at `<dir>/<name>` and `<name>.pub`; returns the public key.
fn ssh_key(dir: &Path, name: &str) -> String {
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", name])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success());
    let public = std::fs::read_to_string(dir.join(format!("{name}.pub"))).unwrap();
    public.trim().to_string()
}

fn ssh_sign(dir: &Path, key: &str, file: &Path) {
    let _ = std::fs::remove_file(signature_of(file));
    let status = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", "cram-release", "-f", key])
        .arg(file)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success());
}

fn signature_of(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.sig", path.display()))
}

#[test]
fn release_publishes_the_signature_and_refuses_what_apps_would_refuse() {
    let (dir, artifact) = project();
    let trusted = ssh_key(dir.path(), "ours");
    ssh_key(dir.path(), "foreign");
    let config = CONFIG.replace(
        "[project]",
        &format!("[project]\ntrusted_keys = [\"{trusted}\"]"),
    );
    std::fs::write(dir.path().join("cram.toml"), config).unwrap();
    let root = dir.path().join("root");
    let release = || {
        cram(
            dir.path(),
            &["release", "--app", "demo", "--target", "local-dir"],
        )
        .arg("--dir")
        .arg(&root)
        .arg("--artifact")
        .arg(&artifact)
        .output()
        .unwrap()
    };

    let out = release();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("unsigned"), "{}", stderr(&out));
    ssh_sign(dir.path(), "foreign", &artifact);
    assert!(!release().status.success());
    assert!(!root.exists());

    ssh_sign(dir.path(), "ours", &artifact);
    let out = release();
    assert!(out.status.success(), "{}", stderr(&out));
    let signature = std::fs::read(signature_of(&artifact)).unwrap();
    for path in [
        ".well-known/cram/channels/stable",
        ".well-known/cram/versions/0.5.0-dev.1",
        "artifacts/demo/0.5.0-dev.1/demo-linux-amd64",
    ] {
        let published = signature_of(&root.join(path));
        assert_eq!(std::fs::read(&published).unwrap(), signature, "{path}");
    }
}

#[test]
fn verify_checks_the_signature_file() {
    let (dir, artifact) = project();
    ssh_key(dir.path(), "ours");
    ssh_key(dir.path(), "foreign");
    let verify = |args: &[&str]| {
        cram(dir.path(), &["verify", "built"])
            .args(args)
            .output()
            .unwrap()
    };
    let out = verify(&[]);
    assert!(stderr(&out).contains("unsigned"), "{}", stderr(&out));
    assert!(!verify(&["--pubkey", "ours.pub"]).status.success());

    ssh_sign(dir.path(), "ours", &artifact);
    let out = verify(&["--pubkey", "ours.pub"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("signature ok"), "{}", stderr(&out));
    assert!(!verify(&["--pubkey", "foreign.pub"]).status.success());

    // Any changed byte, the launcher's too.
    let mut bytes = std::fs::read(&artifact).unwrap();
    bytes[2] ^= 1;
    std::fs::write(&artifact, bytes).unwrap();
    assert!(!verify(&["--pubkey", "ours.pub"]).status.success());
}

#[test]
fn release_refuses_an_artifact_for_another_version() {
    let (dir, artifact) = project();
    let root = dir.path().join("root");
    let out = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--version",
            "9.9.9",
            "--target",
            "local-dir",
            "--dir",
            root.to_str().unwrap(),
            "--artifact",
            artifact.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("0.5.0-dev.1"), "{}", stderr(&out));
    assert!(!root.exists());
}

#[test]
fn release_rejects_path_like_names() {
    let (dir, artifact) = project();
    let out = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--channel",
            "../escape",
            "--target",
            "local-dir",
            "--dir",
            dir.path().join("root").to_str().unwrap(),
            "--artifact",
            artifact.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("invalid channel"), "{}", stderr(&out));
}

#[test]
fn dry_run_describes_and_writes_nothing() {
    let (dir, _) = project();
    let root = dir.path().join("root");
    let out = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--dry-run",
            "--target",
            "local-dir",
            "--dir",
            root.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stderr(&out).contains("would release demo 0.5.0"));
    assert!(!root.exists());
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A bare "website project" with one commit on `main`.
fn website(dir: &Path) -> PathBuf {
    let bare = dir.join("website.git");
    git(
        dir,
        &["init", "--bare", "--initial-branch=main", "website.git"],
    );
    let seed = dir.join("seed");
    git(dir, &["clone", "--quiet", bare.to_str().unwrap(), "seed"]);
    std::fs::write(seed.join("index.html"), "hi").unwrap();
    git(&seed, &["checkout", "-B", "main"]);
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "--quiet", "-m", "seed"]);
    git(&seed, &["push", "--quiet", "origin", "main"]);
    bare
}

fn fake_curl(dir: &Path) -> (PathBuf, PathBuf) {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("curl.log");
    let script = bin.join("curl");
    std::fs::write(
        &script,
        "#!/bin/sh\necho \"ARGS: $*\" >> \"$CURL_LOG\"\ncat >> \"$CURL_LOG\"\nexit 0\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

fn gitlab_env(cmd: &mut Command, bin: &Path, log: &Path) {
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    cmd.env("PATH", path)
        .env("CURL_LOG", log)
        .env("CI_API_V4_URL", "https://gl.example/api/v4")
        .env("CI_PROJECT_ID", "7")
        .env("CI_SERVER_HOST", "gl.example")
        .env("CI_JOB_TOKEN", "jobsecret")
        .env("CI_COMMIT_TAG", "demo-v0.5.0-dev.1");
}

#[test]
fn gitlab_release_uploads_and_commits_pointers() {
    let (dir, artifact) = project();
    let bare = website(dir.path());
    let (bin, log) = fake_curl(dir.path());
    ssh_key(dir.path(), "ours");
    ssh_sign(dir.path(), "ours", &artifact);

    let mut cmd = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--artifact",
            artifact.to_str().unwrap(),
        ],
    );
    gitlab_env(&mut cmd, &bin, &log);
    let out = cmd
        .env("CRAM_WEBSITE_PROJECT", "site/web")
        .env("CRAM_WEBSITE_TOKEN", "websecret")
        .env("CRAM_WEBSITE_URL", format!("file://{}", bare.display()))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let curl = std::fs::read_to_string(&log).unwrap();
    let url =
        "https://gl.example/api/v4/projects/7/packages/generic/demo/0.5.0-dev.1/demo-linux-amd64";
    assert!(curl.contains("--upload-file"), "{curl}");
    assert!(curl.contains(&format!("{url}.sig\n")), "{curl}");
    assert!(curl.contains(&format!("{url}\n")), "{curl}");
    // The token travels on stdin, never in argv.
    assert!(curl.contains("JOB-TOKEN: jobsecret"), "{curl}");
    assert!(!curl
        .lines()
        .any(|l| l.starts_with("ARGS:") && l.contains("jobsecret")));

    let check = dir.path().join("check");
    git(
        dir.path(),
        &["clone", "--quiet", bare.to_str().unwrap(), "check"],
    );
    assert_eq!(
        std::fs::read_to_string(check.join(".well-known/cram/channels/stable")).unwrap(),
        url
    );
    assert_eq!(
        std::fs::read_to_string(check.join(".well-known/cram/versions/0.5.0-dev.1")).unwrap(),
        url
    );

    // Releasing the same thing again changes nothing and still succeeds.
    let mut again = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--artifact",
            artifact.to_str().unwrap(),
        ],
    );
    gitlab_env(&mut again, &bin, &log);
    let out = again
        .env("CRAM_WEBSITE_PROJECT", "site/web")
        .env("CRAM_WEBSITE_TOKEN", "websecret")
        .env("CRAM_WEBSITE_URL", format!("file://{}", bare.display()))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("nothing to commit"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn gitlab_release_without_a_website_exits_42_unless_optional() {
    let (dir, artifact) = project();
    let (bin, log) = fake_curl(dir.path());
    let args = [
        "release",
        "--app",
        "demo",
        "--artifact",
        artifact.to_str().unwrap(),
    ];

    let mut cmd = cram(dir.path(), &args);
    gitlab_env(&mut cmd, &bin, &log);
    let out = cmd.output().unwrap();
    assert_eq!(out.status.code(), Some(42), "{}", stderr(&out));
    assert!(stderr(&out).contains("no update channel moved"));
    // The artifact was still uploaded before the warning.
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("--upload-file"));

    let mut cmd = cram(dir.path(), &args);
    gitlab_env(&mut cmd, &bin, &log);
    let out = cmd.env("CRAM_WEBSITE_OPTIONAL", "true").output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn gitlab_target_names_what_is_missing() {
    let (dir, artifact) = project();
    let out = cram(
        dir.path(),
        &[
            "release",
            "--app",
            "demo",
            "--artifact",
            artifact.to_str().unwrap(),
        ],
    )
    .output()
    .unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("CI_API_V4_URL"), "{}", stderr(&out));
}
