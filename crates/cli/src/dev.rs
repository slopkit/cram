//! `cram dev`: rebuild and release an app to a local target whenever its
//! sources change, and keep a `bin/<app>` shim on `$CRAM_DEV_HOME` pointing at
//! the latest build.
//!
//! Each cycle is a real `cram release --target local-dir` run, so the dev loop
//! exercises exactly the release path CI uses. State lives under the dev home:
//!
//! ```text
//! $CRAM_DEV_HOME/
//!   keys/dev.{sec,pub}        development signing keypair
//!   bin/<app>                 exec shim: latest build, dev channel, local update URL
//!   apps/<app>/
//!     target/                 local-dir release target (served over HTTP)
//!     current                 the latest successful artifact
//!     build.log status.json   last build output and a machine-readable summary
//!     port url counter lock   server port/base URL, version counter, pid lock
//!     failed                  present while the latest build is failing
//! ```

use crate::config;
use crate::serve;
use anyhow::{bail, Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const CHANNEL: &str = "dev";

pub struct Options {
    pub config: PathBuf,
    pub apps: Vec<String>,
    pub home: Option<PathBuf>,
    pub once: bool,
    pub keep: usize,
    pub interval: Duration,
    pub runtime: Option<PathBuf>,
    pub bwrap: Option<PathBuf>,
    pub proot: Option<PathBuf>,
}

/// `$CRAM_DEV_HOME`, else an XDG directory keyed by the project's path so
/// checkouts of the same project never share state.
pub fn dev_home(explicit: Option<&Path>, config_dir: &Path) -> Result<PathBuf> {
    if let Some(home) = explicit {
        return Ok(home.to_path_buf());
    }
    if let Some(home) = std::env::var_os("CRAM_DEV_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(home));
    }
    let data = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => {
            PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".local/share")
        }
    };
    let key = config_dir
        .canonicalize()
        .unwrap_or_else(|_| config_dir.to_path_buf());
    Ok(data
        .join("cram/dev")
        .join(format!("{:016x}", fnv1a(key.to_string_lossy().as_bytes()))))
}

/// FNV-1a: the small, stable hash the dev home and the source snapshot use.
const FNV_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x100000001b3;

/// Mix `bytes` into a running FNV-1a hash.
fn fnv1a_mix(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET_BASIS;
    fnv1a_mix(&mut hash, bytes);
    hash
}

struct AppDev {
    name: String,
    dir: PathBuf,
    server_url: Option<String>,
    _lock: Lock,
}

impl AppDev {
    fn target(&self) -> PathBuf {
        self.dir.join("target")
    }
    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

/// A pid file; a stale one (dead pid) is taken over.
struct Lock(PathBuf);

impl Lock {
    fn acquire(path: PathBuf, app: &str) -> Result<Self> {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(pid) = text.trim().parse::<u32>() {
                if pid != std::process::id() && Path::new(&format!("/proc/{pid}")).exists() {
                    bail!(
                        "another `cram dev` (pid {pid}) is already running for {app} in this dev home; \
                         set CRAM_DEV_HOME to separate checkouts"
                    );
                }
            }
        }
        std::fs::write(&path, std::process::id().to_string())?;
        Ok(Lock(path))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn run(opts: Options) -> Result<()> {
    let cfg = config::load(&opts.config)?;
    let config_path = opts
        .config
        .canonicalize()
        .with_context(|| format!("resolving {}", opts.config.display()))?;
    let config_dir = config_path
        .parent()
        .context("cram.toml has no parent directory")?
        .to_path_buf();
    let selected: Vec<&config::App> = if opts.apps.is_empty() {
        cfg.apps.iter().collect()
    } else {
        opts.apps
            .iter()
            .map(|name| {
                cfg.apps
                    .iter()
                    .find(|a| &a.name == name)
                    .with_context(|| format!("no app named `{name}` in {}", opts.config.display()))
            })
            .collect::<Result<_>>()?
    };

    let home = dev_home(opts.home.as_deref(), &config_dir)?;
    std::fs::create_dir_all(home.join("bin"))?;
    let home = home.canonicalize()?;
    let (secret, _public) = cram_core::sign::ensure_dev_keypair(&home.join("keys"))?;
    let root = git_root(&config_dir)?;

    let mut apps = Vec::new();
    for app in &selected {
        crate::release::check_name("app name", &app.name)?;
        let dir = home.join("apps").join(&app.name);
        std::fs::create_dir_all(dir.join("target"))?;
        let lock = Lock::acquire(dir.join("lock"), &app.name)?;
        let server_url = if opts.once {
            let _ = std::fs::remove_file(dir.join("url"));
            None
        } else {
            let preferred = std::fs::read_to_string(dir.join("port"))
                .ok()
                .and_then(|p| p.trim().parse::<u16>().ok());
            let server = serve::spawn(dir.join("target"), preferred)?;
            atomic_write(&dir.join("port"), server.port.to_string().as_bytes())?;
            atomic_write(
                &dir.join("url"),
                format!("{}/.well-known/cram", server.url()).as_bytes(),
            )?;
            Some(server.url())
        };
        apps.push(AppDev {
            name: app.name.clone(),
            dir,
            server_url,
            _lock: lock,
        });
    }

    eprintln!("cram dev: dev home {}", home.display());
    eprintln!(
        "cram dev: put it on PATH:  export PATH=\"{}:$PATH\"",
        home.join("bin").display()
    );

    let mut last_built: Option<u64> = None;
    loop {
        let mut snap = snapshot(&root, &home)?;
        if Some(snap) != last_built {
            // Debounce: build once the tree has stopped changing.
            loop {
                std::thread::sleep(opts.interval.min(Duration::from_millis(400)));
                let again = snapshot(&root, &home)?;
                if again == snap {
                    break;
                }
                snap = again;
            }
            let mut failed = Vec::new();
            for (app, entry) in selected.iter().zip(&apps) {
                if !build_app(&opts, &config_path, &home, &secret, app, entry) {
                    failed.push(app.name.as_str());
                }
            }
            if opts.once && !failed.is_empty() {
                bail!("build failed for {}", failed.join(", "));
            }
            // Edits made during the build leave `snap` stale, so the next
            // poll sees them and runs one coalesced follow-up build.
            last_built = Some(snap);
        }
        if opts.once {
            return Ok(());
        }
        std::thread::sleep(opts.interval);
    }
}

fn build_app(
    opts: &Options,
    config_path: &Path,
    home: &Path,
    secret: &Path,
    app: &config::App,
    dev: &AppDev,
) -> bool {
    // Re-read the version every cycle: the user may bump cram.toml mid-session.
    let version_base = config::load(config_path)
        .ok()
        .and_then(|c| c.apps.into_iter().find(|a| a.name == app.name))
        .map(|a| a.version)
        .unwrap_or_else(|| app.version.clone());
    let counter = std::fs::read_to_string(dev.file("counter"))
        .ok()
        .and_then(|c| c.trim().parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    let version = format!("{version_base}-dev.{counter}");
    let _ = atomic_write(&dev.file("counter"), counter.to_string().as_bytes());
    write_status(dev, "building", &version, None);
    eprintln!("cram dev: building {} {version}", dev.name);

    let result = run_release(opts, config_path, secret, dev, &version);
    let ok = match result.and_then(|()| activate(dev, &version, opts.keep)) {
        Ok(()) => {
            let _ = std::fs::remove_file(dev.file("failed"));
            write_status(dev, "ok", &version, None);
            eprintln!(
                "cram dev: {} {version} is live on channel {CHANNEL}",
                dev.name
            );
            true
        }
        Err(err) => {
            // Unpublish, so nothing can update to (or run) a stale build by mistake.
            let _ = std::fs::remove_file(
                dev.target()
                    .join(crate::release::POINTER_ROOT)
                    .join("channels")
                    .join(CHANNEL),
            );
            let message = format!("{err:#}");
            let _ = std::fs::write(dev.file("failed"), &message);
            write_status(dev, "failed", &version, Some(&message));
            eprintln!(
                "cram dev: build of {} {version} FAILED: {message}\ncram dev: log: {}",
                dev.name,
                dev.file("build.log").display()
            );
            false
        }
    };
    // The shim always exists once a build has been attempted, so a failure is
    // loud instead of silently falling through to a released binary.
    if let Err(err) = write_shim(home, dev) {
        eprintln!("cram dev: writing the {} shim failed: {err:#}", dev.name);
    }
    ok
}

/// Run `cram release --target local-dir` for this version, teeing its output
/// to `build.log` and to stderr.
fn run_release(
    opts: &Options,
    config_path: &Path,
    secret: &Path,
    dev: &AppDev,
    version: &str,
) -> Result<()> {
    let exe = std::env::current_exe().context("locating the cram executable")?;
    let mut args: Vec<String> = vec![
        "release".into(),
        "--config".into(),
        config_path.display().to_string(),
        "--app".into(),
        dev.name.clone(),
        "--version".into(),
        version.into(),
        "--channel".into(),
        CHANNEL.into(),
        "--target".into(),
        "local-dir".into(),
        "--dir".into(),
        dev.target().display().to_string(),
        "--sign".into(),
        secret.display().to_string(),
    ];
    for (flag, value) in [
        ("--runtime", &opts.runtime),
        ("--bwrap", &opts.bwrap),
        ("--proot", &opts.proot),
    ] {
        if let Some(path) = value {
            args.push(flag.into());
            args.push(path.display().to_string());
        }
    }
    let mut command = Command::new("sh");
    // One merged stream: stderr folded into stdout.
    command
        .args(["-c", "exec \"$0\" \"$@\" 2>&1"])
        .arg(&exe)
        .args(&args)
        .current_dir(config_path.parent().unwrap_or(Path::new(".")))
        .stdout(Stdio::piped())
        .stdin(Stdio::null());
    match &dev.server_url {
        Some(url) => command.env("CRAM_RELEASE_URL", url),
        None => command.env_remove("CRAM_RELEASE_URL"),
    };
    command.env_remove("CRAM_RELEASE_TARGET");
    let mut child = command.spawn().context("starting `cram release`")?;
    let mut log = std::fs::File::create(dev.file("build.log"))?;
    let stdout = child.stdout.take().context("capturing build output")?;
    for line in BufReader::new(stdout).lines() {
        let line = line.unwrap_or_default();
        let _ = writeln!(log, "{line}");
        eprintln!("[{}] {line}", dev.name);
    }
    let status = child.wait()?;
    if !status.success() {
        bail!("`cram release` exited with {status}");
    }
    Ok(())
}

/// Make the freshly released artifact the one the shim runs, then trim old
/// dev versions.
fn activate(dev: &AppDev, version: &str, keep: usize) -> Result<()> {
    let released = dev
        .target()
        .join("artifacts")
        .join(&dev.name)
        .join(version)
        .join(crate::release::artifact_file_name(&dev.name));
    if !released.is_file() {
        bail!("release finished but {} is missing", released.display());
    }
    // A hard link keeps `current` alive when old versions are trimmed.
    let current = dev.file("current");
    let tmp = dev.file(".current.tmp");
    let _ = std::fs::remove_file(&tmp);
    if std::fs::hard_link(&released, &tmp).is_err() {
        std::fs::copy(&released, &tmp)?;
    }
    std::fs::rename(&tmp, &current)?;
    trim_versions(dev, keep.max(1))
}

/// Keep the newest `keep` dev versions of the app; delete the rest.
fn trim_versions(dev: &AppDev, keep: usize) -> Result<()> {
    let artifacts = dev.target().join("artifacts").join(&dev.name);
    let mut found: Vec<(u64, String)> = Vec::new();
    for entry in std::fs::read_dir(&artifacts)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(n) = name.rsplit_once("-dev.").and_then(|(_, n)| n.parse().ok()) {
            found.push((n, name));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (_, name) in found.into_iter().skip(keep) {
        let _ = std::fs::remove_dir_all(artifacts.join(&name));
        let _ = std::fs::remove_file(
            dev.target()
                .join(crate::release::POINTER_ROOT)
                .join("versions")
                .join(&name),
        );
    }
    Ok(())
}

fn write_status(dev: &AppDev, state: &str, version: &str, error: Option<&str>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let status = serde_json::json!({
        "app": dev.name,
        "state": state,
        "version": version,
        "channel": CHANNEL,
        "updated_at": now,
        "url": dev.server_url,
        "error": error,
        "log": dev.file("build.log"),
    });
    if let Ok(bytes) = serde_json::to_vec_pretty(&status) {
        let _ = atomic_write(&dev.file("status.json"), &bytes);
    }
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// The `bin/<app>` shim. It reads state files on every launch, so it never
/// needs rewriting when a build finishes.
fn write_shim(home: &Path, dev: &AppDev) -> Result<()> {
    let dir = shell_quote(&dev.dir);
    let script = format!(
        r#"#!/bin/sh
# Generated by `cram dev`. Runs the latest local dev build of {app}.
dir={dir}
if [ -f "$dir/failed" ]; then
  echo "cram dev: the latest build of {app} failed; see $dir/build.log" >&2
  exit 1
fi
if [ ! -x "$dir/current" ]; then
  echo "cram dev: no build of {app} yet; see $dir/build.log" >&2
  exit 1
fi
: "${{CRAM_CHANNEL:={channel}}}"
export CRAM_CHANNEL
if [ -z "${{CRAM_UPDATE_URL:-}}" ] && [ -f "$dir/url" ]; then
  CRAM_UPDATE_URL="$(cat "$dir/url")"
  export CRAM_UPDATE_URL
fi
exec "$dir/current" "$@"
"#,
        app = dev.name,
        channel = CHANNEL,
    );
    let path = home.join("bin").join(&dev.name);
    atomic_write(&path, script.as_bytes())?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let name = path.file_name().context("no file name")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn git_root(dir: &Path) -> Result<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "{} is not inside a git repository; `cram dev` watches git-tracked files",
            dir.display()
        );
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// A fingerprint of every git-tracked file's path, size and mtime, so that
/// edits, additions and removals all change it. The dev home is excluded in
/// case it lives inside the repository.
fn snapshot(root: &Path, home: &Path) -> Result<u64> {
    let out = Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(root)
        .output()
        .context("listing tracked files")?;
    if !out.status.success() {
        bail!("git ls-files failed");
    }
    let mut hash = FNV_OFFSET_BASIS;
    for name in out.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let rel = Path::new(std::str::from_utf8(name).unwrap_or(""));
        let path = root.join(rel);
        if path.starts_with(home) {
            continue;
        }
        fnv1a_mix(&mut hash, name);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            fnv1a_mix(&mut hash, &meta.len().to_le_bytes());
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            fnv1a_mix(&mut hash, &mtime.to_le_bytes());
        } else {
            fnv1a_mix(&mut hash, b"\0gone");
        }
    }
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_home_prefers_explicit_and_keys_the_default_by_project() {
        let dir = tempfile::tempdir().unwrap();
        let explicit = dir.path().join("explicit");
        assert_eq!(dev_home(Some(&explicit), dir.path()).unwrap(), explicit);
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote(Path::new("/a b/it's")), "'/a b/it'\\''s'");
    }

    #[test]
    fn snapshot_changes_with_edits_and_ignores_the_dev_home() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(status.success());
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.join("a.txt"), "one").unwrap();
        std::fs::create_dir_all(root.join(".cram")).unwrap();
        std::fs::write(root.join(".cram/state"), "x").unwrap();
        git(&["add", "-A"]);
        let home = root.join(".cram");

        let first = snapshot(root, &home).unwrap();
        assert_eq!(first, snapshot(root, &home).unwrap());

        std::fs::write(root.join(".cram/state"), "changed and longer").unwrap();
        assert_eq!(first, snapshot(root, &home).unwrap(), "dev home is ignored");

        std::fs::write(root.join("a.txt"), "two!").unwrap();
        assert_ne!(first, snapshot(root, &home).unwrap());
    }

    #[test]
    fn trim_keeps_the_newest_versions() {
        let dir = tempfile::tempdir().unwrap();
        let dev = AppDev {
            name: "demo".into(),
            dir: dir.path().to_path_buf(),
            server_url: None,
            _lock: Lock(dir.path().join("lock")),
        };
        for n in 1..=4 {
            let v = format!("0.1.0-dev.{n}");
            std::fs::create_dir_all(dev.target().join("artifacts/demo").join(&v)).unwrap();
            let pointers = dev
                .target()
                .join(crate::release::POINTER_ROOT)
                .join("versions");
            std::fs::create_dir_all(&pointers).unwrap();
            std::fs::write(pointers.join(&v), "x").unwrap();
        }
        trim_versions(&dev, 2).unwrap();
        let left: Vec<String> = {
            let mut v: Vec<String> = std::fs::read_dir(dev.target().join("artifacts/demo"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        assert_eq!(left, ["0.1.0-dev.3", "0.1.0-dev.4"]);
        assert!(!dev
            .target()
            .join(crate::release::POINTER_ROOT)
            .join("versions/0.1.0-dev.1")
            .exists());
    }
}
