//! `cram` command-line interface.

mod atomic;
mod build;
mod config;
mod dev;
mod release;
mod serve;
mod version_files;
mod versioning;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use cram_core::artifact;
use slopkit_analytics::cli::{command_path, CliTelemetry};
use std::path::{Path, PathBuf};

/// Public write key of the hosted collector (analytics.slopkit.dev).
const ANALYTICS_WRITE_KEY: &str = "sk_6740c26539eaf391f80516df050c67942dfa337077a076b1";

/// Every subcommand path telemetry may report. Only these words are sent,
/// never arguments, paths or values.
const KNOWN_PATHS: &[&str] = &[
    "build",
    "inspect",
    "verify",
    "keygen",
    "release",
    "promote",
    "dev",
    "serve",
    "bump",
    "version",
    "version check",
    "analytics",
];

#[derive(Parser)]
#[command(name = "cram", version, about = "Build single-file Nix app artifacts")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a self-extracting artifact from a flake.
    Build(Box<build::BuildArgs>),
    /// Print the embedded manifest of an artifact.
    Inspect { artifact: PathBuf },
    /// Validate the container of an artifact and, optionally, its signature.
    Verify {
        artifact: PathBuf,
        /// Trusted minisign public key(s) to verify signatures against: a
        /// public key file (`cram keygen --public`, `minisign -p`) or the
        /// base64 key itself.
        #[arg(long = "pubkey")]
        pubkeys: Vec<String>,
    },
    /// Generate an unencrypted minisign key pair for release signing.
    Keygen {
        #[arg(long, default_value = "cram.sec")]
        secret: PathBuf,
        #[arg(long, default_value = "cram.pub")]
        public: PathBuf,
    },
    /// Build an app, publish it to a release target, and move its channel.
    Release(Box<release::ReleaseArgs>),
    /// Move a channel to an already released version.
    Promote(release::PromoteArgs),
    /// Rebuild and release to a local target on every change, keeping a
    /// `bin/<app>` shim on `$CRAM_DEV_HOME` pointing at the latest build.
    Dev(Box<DevArgs>),
    /// Serve a `local-dir` release target over HTTP on loopback.
    Serve {
        /// The target directory (its web root).
        dir: PathBuf,
        #[arg(long)]
        port: Option<u16>,
    },
    /// Bump an app's version in cram.toml and in its `version_files`.
    Bump {
        #[arg(long, default_value = "cram.toml")]
        config: PathBuf,
        app: String,
        /// major | minor | patch
        part: String,
    },
    /// Inspect an app's version across cram.toml and its `version_files`.
    Version {
        #[command(subcommand)]
        command: VersionCommand,
    },
    /// Show or change anonymous usage telemetry (see the README).
    Analytics {
        #[arg(value_parser = ["on", "off"])]
        action: Option<String>,
    },
}

#[derive(Subcommand)]
enum VersionCommand {
    /// Fail if cram.toml or any `version_files` entry disagrees with the
    /// app's version (or with `--expect`).
    Check {
        #[arg(long, default_value = "cram.toml")]
        config: PathBuf,
        app: String,
        /// The version the files must carry; accepts a tag (`1.2.3`,
        /// `v1.2.3` or `<app>-v1.2.3`), e.g. `$CI_COMMIT_TAG`.
        #[arg(long)]
        expect: Option<String>,
    },
}

#[derive(Args)]
struct DevArgs {
    #[arg(long, default_value = "cram.toml")]
    config: PathBuf,
    /// Only this app (repeatable). Defaults to every app in cram.toml.
    #[arg(long = "app")]
    apps: Vec<String>,
    /// Dev state directory. Defaults to `$CRAM_DEV_HOME`, else an XDG
    /// directory keyed by the project path.
    #[arg(long)]
    home: Option<PathBuf>,
    /// Build and release once, write the shim, and exit (no watching, no
    /// server).
    #[arg(long)]
    once: bool,
    /// Dev versions to keep.
    #[arg(long, env = "CRAM_DEV_KEEP", default_value_t = 5)]
    keep: usize,
    /// Poll interval for source changes, in milliseconds.
    #[arg(long, default_value_t = 1000)]
    interval_ms: u64,
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// Embed this `bwrap` (dev builds use the host's mechanism by default).
    #[arg(long, env = "CRAM_DEV_BWRAP")]
    bwrap: Option<PathBuf>,
    /// Embed this `proot`.
    #[arg(long, env = "CRAM_DEV_PROOT")]
    proot: Option<PathBuf>,
}

fn main() {
    // reqwest is built without a rustls provider; install ring before any
    // client (telemetry, updater) is created.
    slopkit_analytics::ensure_crypto_provider();
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let telemetry = CliTelemetry::new("cram", env!("CARGO_PKG_VERSION"), ANALYTICS_WRITE_KEY);
    let command = command_path(&args, KNOWN_PATHS);
    let code = telemetry.run(&args, &command, || match run(&telemetry) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("cram: {err:#}");
            1
        }
    });
    std::process::exit(code);
}

fn run(telemetry: &CliTelemetry) -> Result<i32> {
    match Cli::parse().command {
        Command::Analytics { action } => Ok(telemetry.command(action.as_deref())),
        command => dispatch(command).map(|()| 0),
    }
}

fn dispatch(command: Command) -> Result<()> {
    match command {
        Command::Build(args) => build::build(*args),
        Command::Inspect { artifact: path } => {
            let manifest = artifact::read_manifest_from_path(&path)?;
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(())
        }
        Command::Verify {
            artifact: path,
            pubkeys,
        } => verify(&path, &pubkeys),
        Command::Keygen { secret, public } => {
            cram_core::sign::generate_keypair(&secret, &public)?;
            eprintln!(
                "wrote secret key {} and public key {}",
                secret.display(),
                public.display()
            );
            Ok(())
        }
        Command::Release(args) => release::release_cmd(*args),
        Command::Promote(args) => release::promote_cmd(args),
        Command::Dev(args) => dev::run(dev::Options {
            config: args.config,
            apps: args.apps,
            home: args.home,
            once: args.once,
            keep: args.keep,
            interval: std::time::Duration::from_millis(args.interval_ms.max(50)),
            runtime: args.runtime,
            bwrap: args.bwrap,
            proot: args.proot,
        }),
        Command::Serve { dir, port } => serve::run(dir, port),
        Command::Bump { config, app, part } => versioning::bump(&config, &app, &part),
        Command::Version {
            command:
                VersionCommand::Check {
                    config,
                    app,
                    expect,
                },
        } => versioning::check(&config, &app, expect.as_deref()),
        Command::Analytics { .. } => unreachable!("handled in run"),
    }
}

/// A `--pubkey` value as the key text: the contents of the file it names,
/// or the value itself when no such file exists (a bare base64 key).
fn read_pubkey(value: &str) -> Result<String> {
    let path = Path::new(value);
    if path.is_file() {
        return std::fs::read_to_string(path)
            .with_context(|| format!("reading public key file {}", path.display()));
    }
    Ok(value.to_string())
}

fn verify(path: &std::path::Path, pubkeys: &[String]) -> Result<()> {
    let pubkeys = pubkeys
        .iter()
        .map(|value| read_pubkey(value))
        .collect::<Result<Vec<_>>>()?;
    let manifest = artifact::read_manifest_from_path(path)?;
    if manifest.schema_version != cram_core::manifest::SCHEMA_VERSION {
        bail!("unsupported schema version {}", manifest.schema_version);
    }

    let mut file = std::fs::File::open(path)?;
    let recomputed = cram_core::verify::integrity(&manifest, &mut file)?;

    if pubkeys.is_empty() {
        if manifest.signatures.is_empty() {
            eprintln!("unsigned (fingerprint {})", manifest.fingerprint);
        } else {
            eprintln!(
                "signed by {} key(s), but no --pubkey given to verify",
                manifest.signers.len().max(1)
            );
        }
    } else {
        if manifest.signatures.is_empty() {
            bail!("artifact is unsigned but --pubkey was given");
        }
        let mut verified = false;
        let mut last: Option<String> = None;
        'outer: for signature in &manifest.signatures {
            for key in &pubkeys {
                match cram_core::sign::verify_fingerprint(
                    std::slice::from_ref(key),
                    &recomputed,
                    signature,
                ) {
                    Ok(()) => {
                        verified = true;
                        break 'outer;
                    }
                    Err(err) => last = Some(err.to_string()),
                }
            }
        }
        if !verified {
            bail!(
                "signature verification failed: {}",
                last.unwrap_or_default()
            );
        }
        eprintln!("signature ok");
    }

    eprintln!(
        "ok: {} {} ({} store paths, fingerprint {})",
        manifest.name,
        manifest.version,
        manifest.payload.len(),
        manifest.fingerprint
    );
    Ok(())
}

/// The directory manifest-relative source paths are resolved against.
fn manifest_base_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Make a local path from the manifest relative to the manifest's directory.
fn resolve_local_path(path: &str, base_dir: &Path) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base_dir.join(path)
    }
}

/// Resolve `project.sign_key`, which names an environment variable holding the
/// path to the minisign secret key.
fn resolve_sign_path(var: &str) -> Result<PathBuf> {
    let path =
        std::env::var(var).with_context(|| format!("sign_key env var `{var}` is not set"))?;
    Ok(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pubkey_is_read_from_a_file_or_taken_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let (secret, public) = (dir.path().join("k.sec"), dir.path().join("k.pub"));
        cram_core::sign::generate_keypair(&secret, &public).unwrap();
        let key = cram_core::sign::public_key_of(&secret).unwrap();
        let from_file = read_pubkey(public.to_str().unwrap()).unwrap();
        assert!(from_file.contains("minisign public key"));
        assert!(from_file.contains(&key));
        assert_eq!(read_pubkey(&key).unwrap(), key);
    }

    #[test]
    fn command_path_reports_only_the_subcommand() {
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_path(
                &args(&["version", "check", "--expect", "v1.2.3", "my-app"]),
                KNOWN_PATHS
            ),
            "version check"
        );
        assert_eq!(
            command_path(&args(&["build", "--out", "/secret/app"]), KNOWN_PATHS),
            "build"
        );
        assert_eq!(command_path(&args(&["/secret/app"]), KNOWN_PATHS), "");
    }

    #[test]
    fn known_paths_match_the_parser() {
        use clap::CommandFactory;
        let cli = Cli::command();
        for path in KNOWN_PATHS {
            let mut cmd = &cli;
            for word in path.split(' ') {
                cmd = cmd
                    .find_subcommand(word)
                    .unwrap_or_else(|| panic!("`{path}` is not a cram subcommand"));
            }
        }
        for sub in cli.get_subcommands() {
            assert!(
                KNOWN_PATHS.contains(&sub.get_name()),
                "`{}` is missing from KNOWN_PATHS",
                sub.get_name()
            );
        }
    }

    #[test]
    fn manifest_base_dir_uses_manifest_parent() {
        assert_eq!(
            manifest_base_dir(Path::new("/some/dir/cram.toml")),
            PathBuf::from("/some/dir")
        );
        assert_eq!(
            manifest_base_dir(Path::new("cram.toml")),
            PathBuf::from(".")
        );
    }
}
