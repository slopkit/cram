//! `cram` command-line interface.

mod atomic;
mod build;
mod config;
mod dev;
mod release;
mod serve;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use cram_core::artifact;
use std::path::{Path, PathBuf};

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
        /// Trusted minisign public key(s) to verify signatures against.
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
    /// Bump an app's version in cram.toml.
    Bump {
        #[arg(long, default_value = "cram.toml")]
        config: PathBuf,
        app: String,
        /// major | minor | patch
        part: String,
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
    if let Err(err) = run() {
        eprintln!("cram: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match Cli::parse().command {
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
        Command::Bump { config, app, part } => bump(&config, &app, &part),
    }
}

fn bump(path: &std::path::Path, app: &str, part: &str) -> Result<()> {
    let cfg = config::load(path)?;
    let current = &cfg
        .apps
        .iter()
        .find(|a| a.name == app)
        .with_context(|| format!("no app named `{app}`"))?
        .version;
    let mut it = current.split('.').map(|s| s.parse::<u64>());
    let (mut maj, mut min, mut pat) = match (it.next(), it.next(), it.next()) {
        (Some(Ok(a)), Some(Ok(b)), Some(Ok(c))) => (a, b, c),
        _ => bail!("version `{current}` is not major.minor.patch"),
    };
    if it.next().is_some() {
        bail!("version `{current}` has more than three components (major.minor.patch)");
    }
    match part {
        "major" => {
            maj += 1;
            min = 0;
            pat = 0;
        }
        "minor" => {
            min += 1;
            pat = 0;
        }
        "patch" => {
            pat += 1;
        }
        other => bail!("unknown part `{other}` (major|minor|patch)"),
    }
    let new = format!("{maj}.{min}.{pat}");
    config::write_version(path, app, &new)?;
    eprintln!("{app} {current} -> {new}");
    Ok(())
}

fn verify(path: &std::path::Path, pubkeys: &[String]) -> Result<()> {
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
            for key in pubkeys {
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
