//! `cram release --target pile`, and moving an app from a GitLab update domain
//! to Pile, as installed copies see it.
//!
//! Pile is a stand-in here that answers as `pile-packages` does. To run the
//! same tests against a real server, name one that holds nothing of value with
//! a token that may administer and release:
//!
//! ```console
//! $ CRAM_TEST_PILE_URL=http://127.0.0.1:7461 CRAM_TEST_PILE_ORG=acme \
//!     CRAM_TEST_PILE_REPO=tools/demo CRAM_TEST_PILE_TOKEN=… \
//!     cargo test -p cram-cli --test pile
//! ```

use cram_core::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, Manifest, StoreSpec, UpdateSpec, SCHEMA_VERSION,
};
use cram_core::settings::Ref;
use cram_core::update::{self, UpdateOptions};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

// ------------------------------------------------------------ the two servers

/// Files by path. Below `/pkg/` it follows Pile's rules, everything else is
/// GitLab's registry and the website, where a `PUT` is a file that `GET` reads.
#[derive(Default)]
struct Store {
    files: HashMap<String, Vec<u8>>,
    public: Vec<String>,
}

#[derive(Clone)]
struct Server {
    url: String,
    store: Arc<Mutex<Store>>,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = Self {
            url,
            store: Arc::default(),
        };
        let own = server.clone();
        std::thread::spawn(move || {
            for sock in listener.incoming().flatten() {
                let own = own.clone();
                std::thread::spawn(move || own.answer(sock));
            }
        });
        server
    }

    fn put(&self, path: &str, body: Vec<u8>) {
        self.store.lock().unwrap().files.insert(path.into(), body);
    }

    fn answer(&self, sock: TcpStream) {
        let mut reader = BufReader::new(sock);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut words = line.split_whitespace();
        let (Some(method), Some(target)) = (words.next(), words.next()) else {
            return;
        };
        let path = target.split('?').next().unwrap().to_string();
        let (mut length, mut signed_in) = (0, false);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let Some((name, value)) = header.trim_end().split_once(": ") else {
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "content-length" => length = value.parse().unwrap(),
                "authorization" => signed_in = value == "Bearer secret",
                "expect" => reader
                    .get_mut()
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                    .unwrap(),
                _ => {}
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let (status, body) = self.serve(method, &path, body, signed_in);
        let head = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let mut sock = reader.into_inner();
        let _ = sock.write_all(head.as_bytes());
        if method != "HEAD" {
            let _ = sock.write_all(&body);
        }
    }

    fn serve(&self, method: &str, path: &str, body: Vec<u8>, signed_in: bool) -> (u16, Vec<u8>) {
        let mut store = self.store.lock().unwrap();
        let problem = |status, text: &str| (status, format!(r#"{{"message":"{text}"}}"#).into());
        let Some(rest) = path.strip_prefix("/pkg/acme/files/") else {
            return match (method, store.files.get(path)) {
                ("PUT", _) => {
                    store.files.insert(path.into(), body);
                    (201, Vec::new())
                }
                (_, Some(file)) => (200, file.clone()),
                _ => (404, Vec::new()),
            };
        };
        let package = rest.split('/').next().unwrap().to_string();
        if !signed_in && !store.public.contains(&package) {
            return problem(404, "package not found");
        }
        if let Some(asked) = rest.split_once("/.well-known/cram/").map(|(_, a)| a) {
            let version = match asked.split_once('/').unwrap() {
                ("channels", tag) => store
                    .files
                    .get(&format!("/pkg/acme/files/{package}/-/tags/{tag}"))
                    .cloned(),
                (_, version) => Some(version.into()),
            }
            .map(|v| String::from_utf8(v).unwrap());
            return match version {
                Some(v) => (
                    200,
                    format!(
                        "{}/pkg/acme/files/{package}/{v}/{package}-linux-amd64",
                        self.url
                    )
                    .into(),
                ),
                None => problem(404, "channel not found"),
            };
        }
        match (method, store.files.get(path)) {
            ("PUT", _) if !signed_in => problem(401, "sign in first"),
            ("PUT", Some(there)) if !path.contains("/-/tags/") && *there != body => {
                problem(409, "is published with other contents")
            }
            ("PUT", _) => {
                store.files.insert(path.into(), body);
                (201, Vec::new())
            }
            (_, Some(file)) => (200, file.clone()),
            _ => problem(404, "file not found"),
        }
    }
}

/// Pile, real or not, with an app name that no earlier run used.
struct Pile {
    url: String,
    org: String,
    repo: String,
    token: String,
    app: String,
    own: Option<Server>,
}

impl Pile {
    fn new(app: &str) -> Self {
        let Ok(url) = std::env::var("CRAM_TEST_PILE_URL") else {
            let own = Server::start();
            return Self {
                url: own.url.clone(),
                org: "acme".into(),
                repo: "tools/demo".into(),
                token: "secret".into(),
                app: app.into(),
                own: Some(own),
            };
        };
        let var = |name: &str| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis();
        Self {
            url,
            org: var("CRAM_TEST_PILE_ORG"),
            repo: var("CRAM_TEST_PILE_REPO"),
            token: var("CRAM_TEST_PILE_TOKEN"),
            app: format!("{app}{now}"),
            own: None,
        }
    }

    fn base(&self) -> String {
        format!(
            "{}/pkg/{}/files/{}/.well-known/cram",
            self.url, self.org, self.app
        )
    }

    /// What an admin does once in Pile's own pages.
    fn make_public(&self) {
        if let Some(own) = &self.own {
            own.store.lock().unwrap().public.push(self.app.clone());
            return;
        }
        let api = |args: &[&str], path: &str| {
            let out = Command::new("curl")
                .args(["-fsS", "-H"])
                .arg(format!("Authorization: Bearer {}", self.token))
                .args(args)
                .arg(format!("{}/api/{}/packages{path}", self.url, self.org))
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", stderr(&out));
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
        };
        let found = api(&[], &format!("?q={}", self.app));
        let id = found[0]["id"].as_str().unwrap().to_string();
        let json = "Content-Type: application/json";
        api(
            &["-X", "PATCH", "-H", json, "-d", r#"{"public":true}"#],
            &format!("/{id}"),
        );
    }

    fn cram(&self, dir: &Path, args: &[&str]) -> Command {
        let first = [args[0], "--app", &self.app, "--target", "pile"];
        let mut cmd = cram(dir, &[&first, &args[1..]].concat());
        cmd.env("PILE_URL", &self.url)
            .env("PILE_ORG", &self.org)
            .env("PILE_REPO", &self.repo)
            .env("PILE_TOKEN", &self.token);
        cmd
    }
}

// ------------------------------------------------------------------- the app

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn cram(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cram"));
    cmd.args(args).current_dir(dir);
    for (name, _) in std::env::vars() {
        let ours = ["CI", "CRAM_", "PILE"].iter().any(|p| name.starts_with(p));
        if ours {
            cmd.env_remove(name);
        }
    }
    cmd
}

fn manifest(app: &str, version: &str, base: &str, key: &str) -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        name: app.into(),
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
        fingerprint: fingerprint(app, version, &[]),
        gc: GcPolicy { max_age_days: 30 },
        licenses: Vec::new(),
        update: Some(UpdateSpec {
            base: base.into(),
            trusted_keys: vec![key.into()],
        }),
    }
}

/// A signed build of `manifest` in `dir`.
fn build(dir: &Path, manifest: &Manifest) -> PathBuf {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer
        .start_file(cram_core::artifact::MANIFEST_MEMBER, stored)
        .unwrap();
    writer
        .write_all(&manifest.to_json_bytes_pretty().unwrap())
        .unwrap();
    let zip = writer.finish().unwrap().into_inner();
    let path = dir.join(format!("build-{}", manifest.version));
    std::fs::write(&path, cram_core::artifact::assemble(b"#!launcher\n", &zip)).unwrap();
    let _ = std::fs::remove_file(format!("{}.sig", path.display()));
    run(
        dir,
        "ssh-keygen",
        &[
            "-q",
            "-Y",
            "sign",
            "-n",
            "cram-release",
            "-f",
            "key",
            path.to_str().unwrap(),
        ],
    );
    path
}

fn run(dir: &Path, program: &str, args: &[&str]) {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{program} {args:?}: {}", stderr(&out));
}

fn new_key(dir: &Path) -> String {
    run(
        dir,
        "ssh-keygen",
        &["-q", "-t", "ed25519", "-N", "", "-C", "", "-f", "key"],
    );
    let public = std::fs::read_to_string(dir.join("key.pub")).unwrap();
    public.trim().to_string()
}

fn write_config(dir: &Path, app: &str, key: &str, update_url: Option<&str>) {
    let update_url = update_url.map_or(String::new(), |url| format!("update_url = \"{url}\"\n"));
    let text = format!(
        "[project]\ntrusted_keys = [\"{key}\"]\n\n[[app]]\nname = \"{app}\"\nversion = \"1.0.0\"\n\
         domain = \"demo.example\"\n{update_url}channels = [\"stable\", \"beta\"]\nflake = \".#x\"\nbin = \"bin/x\"\n"
    );
    std::fs::write(dir.join("cram.toml"), text).unwrap();
}

/// What `<app> update` leaves of an installed copy: its version, or the error.
fn updated(dir: &Path, installed: &Path, channel: &str) -> Result<String, String> {
    let copy = dir.join("installed");
    if copy != installed {
        std::fs::copy(installed, &copy).unwrap();
    }
    let manifest = cram_core::artifact::read_manifest_from_path(&copy).unwrap();
    let options = UpdateOptions {
        reference: Some(Ref::Channel(channel.into())),
        skip_signature: false,
    };
    update::run(&copy, &manifest, &options).map_err(|err| format!("{err:#}"))?;
    let now = cram_core::artifact::read_manifest_from_path(&copy).unwrap();
    Ok(now.version)
}

// ----------------------------------------------------------------- scenarios

#[test]
fn a_release_in_pile_reaches_installed_copies_and_channels_are_tags() {
    let pile = Pile::new("demo");
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let key = new_key(dir);
    let app = pile.app.as_str();
    write_config(dir, app, &key, Some(&pile.base()));
    let old = build(dir, &manifest(app, "0.9.0", &pile.base(), &key));
    let one = build(dir, &manifest(app, "1.0.0", &pile.base(), &key));
    let two = build(dir, &manifest(app, "1.1.0", &pile.base(), &key));
    let release = |file: &Path, channel: &str| {
        let args = ["release", "--channel", channel, "--artifact"];
        pile.cram(dir, &args).arg(file).output().unwrap()
    };

    // A package begins private, and nobody who installed the app has a token.
    let out = release(&one, "stable");
    assert_eq!(out.status.code(), Some(42), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("has to be public"),
        "{}",
        stderr(&out)
    );
    assert!(updated(dir, &old, "stable").is_err());
    pile.make_public();
    // The same release once more is fine, as after a Check that broke off.
    let out = release(&one, "stable");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(updated(dir, &old, "stable").unwrap(), "1.0.0");

    // A beta does not move stable, until it is promoted.
    assert!(release(&two, "beta").status.success());
    assert_eq!(updated(dir, &old, "stable").unwrap(), "1.0.0");
    assert_eq!(updated(dir, &old, "beta").unwrap(), "1.1.0");
    let promote = |version: &str| {
        let args = ["promote", "--version", version];
        pile.cram(dir, &args).output().unwrap()
    };
    assert!(promote("1.1.0").status.success());
    assert_eq!(updated(dir, &old, "stable").unwrap(), "1.1.0");
    // And back.
    assert!(promote("1.0.0").status.success());
    assert_eq!(updated(dir, &old, "stable").unwrap(), "1.0.0");
    let out = promote("7.7.7");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("7.7.7 is not in Pile"),
        "{}",
        stderr(&out)
    );

    // A version that is out cannot become something else.
    let mut other = manifest(app, "1.0.0", &pile.base(), &key);
    other.gc.max_age_days = 31;
    let out = release(&build(dir, &other), "stable");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("HTTP 409"), "{}", stderr(&out));
}

#[test]
fn a_wrong_token_is_told_and_never_shown() {
    let pile = Pile::new("told");
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let key = new_key(dir);
    write_config(dir, &pile.app, &key, Some(&pile.base()));
    let one = build(dir, &manifest(&pile.app, "1.0.0", &pile.base(), &key));
    let file = dir.join("token");
    std::fs::write(&file, "pile_wrongsecret\n").unwrap();
    let out = pile
        .cram(dir, &["release", "--artifact"])
        .arg(one)
        .env_remove("PILE_TOKEN")
        .env("PILE_TOKEN_FILE", &file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(!stderr(&out).contains("wrongsecret"), "{}", stderr(&out));

    let out = pile
        .cram(dir, &["release", "--dry-run"])
        .env_remove("PILE_TOKEN")
        .output()
        .unwrap();
    assert!(stderr(&out).contains("PILE_TOKEN"), "{}", stderr(&out));
}

/// The whole way of an app from a GitLab update domain to Pile. The GitLab
/// side is the target as it always was, with real `curl` and `git`.
#[test]
fn the_last_release_on_gitlab_moves_installed_copies_to_pile() {
    let pile = Pile::new("moving");
    let gitlab = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let key = new_key(dir);
    let app = pile.app.as_str();
    let old_base = format!("{}/.well-known/cram", gitlab.url);

    run(
        dir,
        "git",
        &["init", "-q", "--bare", "-b", "main", "website.git"],
    );
    let seed = dir.join("seed");
    run(dir, "git", &["init", "-q", "-b", "main", "seed"]);
    let commit = "commit --quiet --allow-empty -m seed";
    let who = [
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "-c",
        "commit.gpgsign=false",
    ];
    run(
        &seed,
        "git",
        &[&who[..], &commit.split(' ').collect::<Vec<_>>()].concat(),
    );
    run(&seed, "git", &["push", "-q", "../website.git", "main"]);

    // What the website's deploy does after the pointers were committed.
    let deploy = || {
        let _ = std::fs::remove_dir_all(dir.join("site"));
        run(dir, "git", &["clone", "-q", "website.git", "site"]);
        for kind in ["channels", "versions"] {
            let at = dir.join("site/.well-known/cram").join(kind);
            for file in std::fs::read_dir(at).into_iter().flatten().flatten() {
                let name = file.file_name().into_string().unwrap();
                let path = format!("/.well-known/cram/{kind}/{name}");
                gitlab.put(&path, std::fs::read(file.path()).unwrap());
            }
        }
    };
    let on_gitlab = |args: &[&str]| {
        let out = cram(dir, args)
            .args(["--app", app])
            .env("CI_API_V4_URL", format!("{}/api/v4", gitlab.url))
            .env("CI_PROJECT_ID", "7")
            .env("CI_SERVER_HOST", "gl.example")
            .env("CRAM_GITLAB_TOKEN", "glsecret")
            .env("CRAM_WEBSITE_PROJECT", "site/web")
            .env("CRAM_WEBSITE_TOKEN", "websecret")
            .env("CRAM_WEBSITE_URL", dir.join("website.git"))
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "commit.gpgsign")
            .env("GIT_CONFIG_VALUE_0", "false")
            .output()
            .unwrap();
        deploy();
        out
    };

    // Life before Pile.
    write_config(dir, app, &key, None);
    let first = build(dir, &manifest(app, "1.0.0", &old_base, &key));
    let second = build(dir, &manifest(app, "1.1.0", &old_base, &key));
    let out = on_gitlab(&["release", "--artifact", second.to_str().unwrap()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.1.0");

    // `update_url` alone is not enough: Pile has to have the release first.
    write_config(dir, app, &key, Some(&pile.base()));
    let last = build(dir, &manifest(app, "1.2.0", &pile.base(), &key));
    let last_on_gitlab = ["release", "--artifact", last.to_str().unwrap()];
    let out = on_gitlab(&last_on_gitlab);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("Release this file there first"),
        "{}",
        stderr(&out)
    );
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.1.0");

    let in_pile = |file: &Path| {
        let args = ["release", "--artifact"];
        pile.cram(dir, &args).arg(file).output().unwrap()
    };
    // Nor while the package is private.
    assert_eq!(in_pile(&last).status.code(), Some(42));
    assert!(!on_gitlab(&last_on_gitlab).status.success());
    pile.make_public();
    assert!(in_pile(&last).status.success());
    // Another build of the same version is not the same release.
    let mut other = manifest(app, "1.2.0", &pile.base(), &key);
    other.gc.max_age_days = 31;
    let kept = std::fs::read(&last).unwrap();
    let signature = std::fs::read(dir.join("build-1.2.0.sig")).unwrap();
    build(dir, &other);
    let out = on_gitlab(&last_on_gitlab);
    assert!(
        stderr(&out).contains("has another file"),
        "{}",
        stderr(&out)
    );
    std::fs::write(&last, kept).unwrap();
    std::fs::write(dir.join("build-1.2.0.sig"), signature).unwrap();

    // The last release on the old address.
    let out = on_gitlab(&last_on_gitlab);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("installed copies move to"),
        "{}",
        stderr(&out)
    );
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.2.0");
    let moved = dir.join("moved");
    std::fs::copy(dir.join("installed"), &moved).unwrap();

    // From here on only Pile. Whoever moved gets it at once, and whoever slept
    // through it comes to the last release first and then the same way.
    let next = build(dir, &manifest(app, "1.3.0", &pile.base(), &key));
    assert!(in_pile(&next).status.success());
    assert_eq!(updated(dir, &moved, "stable").unwrap(), "1.3.0");
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.2.0");
    assert_eq!(
        updated(dir, &dir.join("installed"), "stable").unwrap(),
        "1.3.0"
    );

    // The old address can still go back to a release that stays on it, and to
    // the last one again although Pile has gone on.
    let out = on_gitlab(&["promote", "--version", "1.1.0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.1.0");
    let out = on_gitlab(&["promote", "--version", "1.2.0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(updated(dir, &first, "stable").unwrap(), "1.2.0");
}
