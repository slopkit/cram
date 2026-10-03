//! `cram` command-line interface.

#[allow(dead_code)]
mod config;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use cram_core::{
    artifact,
    pack::{self, BuildOptions},
};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "cram", version, about = "Build single-file Nix app artifacts")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a self-extracting artifact from a flake.
    Build(Box<BuildArgs>),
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
}

#[derive(Args)]
struct BuildArgs {
    /// Flake installable whose default output is the app closure.
    #[arg(long, conflicts_with = "devenv")]
    flake: Option<String>,
    /// Pack a devenv project's environment instead of a flake.
    #[arg(long, value_name = "DIR", conflicts_with = "flake")]
    devenv: Option<PathBuf>,
    /// Main executable, absolute or relative to the flake output (e.g. bin/hello).
    #[arg(long)]
    bin: String,
    #[arg(long)]
    name: String,
    #[arg(long, default_value = "0.1.0")]
    version: String,
    #[arg(short, long)]
    output: PathBuf,
    /// Launcher ELF to append the payload to. Defaults to `cram-runtime`
    /// next to this executable, or $CRAM_RUNTIME.
    #[arg(long)]
    runtime: Option<PathBuf>,
    /// GC paths unused for more than this many days.
    #[arg(long, default_value_t = 30)]
    gc_max_age_days: u64,
    /// External process-manager command, e.g. --process-manager devenv up.
    #[arg(long, value_delimiter = ' ', num_args = 1..)]
    process_manager: Option<Vec<String>>,
    /// URL (file:// or http(s)://) a newer artifact can be fetched from on `update`.
    #[arg(long)]
    update_url: Option<String>,
    /// minisign secret key file; signs the artifact fingerprint (and pins the
    /// matching public key for `update` verification).
    #[arg(long)]
    sign: Option<PathBuf>,
    /// Also write the CycloneDX SBOM to this path (it is always embedded).
    #[arg(long)]
    sbom: Option<PathBuf>,
    /// Also write third-party notices to this path (always embedded).
    #[arg(long)]
    notices: Option<PathBuf>,
    /// Static `bwrap` binary to embed (built via `nix-build nix/mechanisms.nix -A bwrap`).
    #[arg(long)]
    bwrap: Option<PathBuf>,
    /// Static `proot` binary to embed (built via `nix-build nix/mechanisms.nix -A proot`).
    #[arg(long)]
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
        Command::Build(args) => build(*args),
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
    }
}

fn verify(path: &std::path::Path, pubkeys: &[String]) -> Result<()> {
    let manifest = artifact::read_manifest_from_path(path)?;
    if manifest.schema_version != cram_core::manifest::SCHEMA_VERSION {
        bail!("unsupported schema version {}", manifest.schema_version);
    }

    let recomputed =
        cram_core::manifest::fingerprint(&manifest.name, &manifest.version, &manifest.payload);
    if recomputed != manifest.fingerprint {
        bail!("fingerprint mismatch: artifact payload does not match its fingerprint");
    }

    let mut file = std::fs::File::open(path)?;
    let zip_bytes = artifact::read_zip_bytes(&mut file)?;
    let entries: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
    cram_core::store::verify_payload(&zip_bytes, &entries)
        .map_err(|err| anyhow::anyhow!("payload integrity check failed: {err}"))?;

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

fn build(args: BuildArgs) -> Result<()> {
    let runtime = match args.runtime {
        Some(path) => path,
        None => default_runtime()?,
    };
    let (flake, env) = match (&args.flake, &args.devenv) {
        (Some(flake), None) => (flake.clone(), BTreeMap::new()),
        (None, Some(dir)) => {
            let devenv = cram_adapter_devenv::resolve(dir)
                .with_context(|| format!("resolving devenv project {}", dir.display()))?;
            eprintln!("cram: devenv profile {}", devenv.profile);
            (devenv.profile, devenv.env)
        }
        _ => bail!("provide exactly one of --flake or --devenv"),
    };
    let opts = BuildOptions {
        flake,
        env,
        bin: args.bin,
        name: args.name,
        version: args.version,
        runtime,
        output: args.output.clone(),
        gc_max_age_days: args.gc_max_age_days,
        process_manager: args.process_manager,
        licenses: Vec::new(),
        update_url: args.update_url,
        sign_with: args.sign,
        sbom_out: args.sbom,
        notices_out: args.notices,
        bwrap: args.bwrap,
        proot: args.proot,
    };
    let manifest = pack::build(&opts)?;
    eprintln!(
        "built {} {} -> {} ({} store paths, {} bytes manifest)",
        manifest.name,
        manifest.version,
        args.output.display(),
        manifest.payload.len(),
        manifest.to_json_bytes_pretty()?.len()
    );
    Ok(())
}

fn default_runtime() -> Result<PathBuf> {
    if let Ok(path) = std::env::var("CRAM_RUNTIME") {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().context("cannot resolve current executable")?;
    let dir = exe.parent().context("executable has no parent directory")?;
    let candidate = dir.join("cram-runtime");
    if candidate.exists() {
        Ok(candidate)
    } else {
        bail!(
            "could not find launcher `cram-runtime` next to {}; pass --runtime",
            exe.display()
        )
    }
}
