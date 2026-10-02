//! `cram` command-line interface.

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use cram_core::{
    artifact,
    pack::{self, BuildOptions},
};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "cram",
    version,
    about = "Build single-file Nix app artifacts"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Build a self-extracting artifact from a flake.
    Build(BuildArgs),
    /// Print the embedded manifest of an artifact.
    Inspect { artifact: PathBuf },
    /// Validate the container of an artifact.
    Verify { artifact: PathBuf },
}

#[derive(Args)]
struct BuildArgs {
    /// Flake installable whose default output is the app closure.
    #[arg(long)]
    flake: String,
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
}

fn main() {
    if let Err(err) = run() {
        eprintln!("cram: {err:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Build(args) => build(args),
        Command::Inspect { artifact: path } => {
            let manifest = artifact::read_manifest_from_path(&path)?;
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(())
        }
        Command::Verify { artifact: path } => {
            let manifest = artifact::read_manifest_from_path(&path)?;
            if manifest.schema_version != cram_core::manifest::SCHEMA_VERSION {
                bail!("unsupported schema version {}", manifest.schema_version);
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
    }
}

fn build(args: BuildArgs) -> Result<()> {
    let runtime = match args.runtime {
        Some(path) => path,
        None => default_runtime()?,
    };
    let opts = BuildOptions {
        flake: args.flake,
        bin: args.bin,
        name: args.name,
        version: args.version,
        runtime,
        output: args.output.clone(),
        gc_max_age_days: args.gc_max_age_days,
        process_manager: args.process_manager,
        licenses: Vec::new(),
        update_url: args.update_url,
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
