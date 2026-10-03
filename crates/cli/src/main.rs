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
struct BuildArgs {
    /// Flake installable whose default output is the app closure.
    #[arg(long, conflicts_with = "devenv")]
    flake: Option<String>,
    /// Pack a devenv project's environment instead of a flake.
    #[arg(long, value_name = "DIR", conflicts_with = "flake")]
    devenv: Option<PathBuf>,
    /// Build every app (or one with --app) from a cram.toml manifest. App
    /// identity, source, update, and signing come from the manifest.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = [
            "flake",
            "devenv",
            "sign",
            "update_url",
            "bin",
            "name",
            "version",
        ]
    )]
    config: Option<PathBuf>,
    /// With --config, build only this app.
    #[arg(long, requires = "config")]
    app: Option<String>,
    /// Main executable, absolute or relative to the flake output (e.g. bin/hello).
    #[arg(long, required_unless_present = "config")]
    bin: Option<String>,
    #[arg(long, required_unless_present = "config")]
    name: Option<String>,
    /// Defaults to `0.1.0` for a single `--flake`/`--devenv` build.
    #[arg(long)]
    version: Option<String>,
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
    match &args.config {
        Some(path) => build_from_config(&args, path),
        None => build_one(&args, None, args.sign.clone(), None),
    }
}

/// Build every selected app from a `cram.toml` manifest. With `--app`, a single
/// app is written to `-o` (a file); otherwise every app is written to
/// `<output-dir>/<app-name>`.
fn build_from_config(args: &BuildArgs, path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let base_dir = manifest_base_dir(path);
    let selected: Vec<&config::App> = match &args.app {
        Some(name) => cfg.apps.iter().filter(|a| &a.name == name).collect(),
        None => cfg.apps.iter().collect(),
    };
    if selected.is_empty() {
        match &args.app {
            Some(name) => bail!("no app named `{name}` in {}", path.display()),
            None => bail!("{}: no [[app]] entries", path.display()),
        }
    }
    if args.app.is_none() && (args.sbom.is_some() || args.notices.is_some()) {
        bail!(
            "building all apps cannot share a single --sbom/--notices sidecar; pass --app <name>"
        );
    }
    let sign = cfg
        .project
        .sign_key
        .as_deref()
        .map(resolve_sign_path)
        .transpose()?;
    if args.app.is_none() {
        std::fs::create_dir_all(&args.output)
            .with_context(|| format!("creating output directory {}", args.output.display()))?;
    }
    for app in selected {
        build_one(args, Some(app), sign.clone(), Some(&base_dir))?;
    }
    Ok(())
}

/// The directory manifest-relative source paths are resolved against.
fn manifest_base_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Resolve `project.sign_key`, which names an environment variable holding the
/// path to the minisign secret key.
fn resolve_sign_path(var: &str) -> Result<PathBuf> {
    let path =
        std::env::var(var).with_context(|| format!("sign_key env var `{var}` is not set"))?;
    Ok(PathBuf::from(path))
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

/// Resolve a flake installable, making a path-like reference (`path:`, `./`,
/// `../`, `.`, `.#attr`, an absolute path) relative to the manifest directory.
/// Registry and URL references are returned unchanged.
fn resolve_flake(flake: &str, base_dir: &Path) -> String {
    if let Some(rest) = flake.strip_prefix("path:") {
        return format!("path:{}", resolve_local_path(rest, base_dir).display());
    }
    let (path, attr) = match flake.split_once('#') {
        Some((path, attr)) => (path, Some(attr)),
        None => (flake, None),
    };
    if !path_is_local(path) {
        return flake.to_string();
    }
    let base = base_dir.join(path);
    match attr {
        Some(attr) => format!("{}#{attr}", base.display()),
        None => base.display().to_string(),
    }
}

fn path_is_local(path: &str) -> bool {
    path.is_empty()
        || Path::new(path).is_absolute()
        || path == "."
        || path == ".."
        || path.starts_with("./")
        || path.starts_with("../")
}

/// Resolve an app's source (`devenv` profile plus its captured env, or a flake
/// installable) into the `(flake, env)` pair `pack::build` consumes. Path-like
/// references are relative to `base_dir` (the manifest's directory).
fn app_source(app: &config::App, base_dir: &Path) -> Result<(String, BTreeMap<String, String>)> {
    match (&app.devenv, &app.flake) {
        (Some(dir), None) => {
            let dir = resolve_local_path(dir, base_dir);
            let devenv = cram_adapter_devenv::resolve(&dir)
                .with_context(|| format!("resolving devenv project {}", dir.display()))?;
            eprintln!("cram: devenv profile {}", devenv.profile);
            Ok((devenv.profile, devenv.env))
        }
        (None, Some(flake)) => Ok((resolve_flake(flake, base_dir), BTreeMap::new())),
        _ => bail!(
            "app `{}`: exactly one of `devenv` or `flake` is required",
            app.name
        ),
    }
}

/// Resolve an app's external process manager: a value set in the manifest wins,
/// otherwise fall back to `--process-manager`.
fn pick_process_manager(app: Option<&[String]>, cli: Option<&[String]>) -> Option<Vec<String>> {
    app.map(<[String]>::to_vec)
        .or_else(|| cli.map(<[String]>::to_vec))
}

/// Build one artifact: either a single `--flake`/`--devenv` build (when `app`
/// is `None`) or one app from `--config`.
fn build_one(
    args: &BuildArgs,
    app: Option<&config::App>,
    sign: Option<PathBuf>,
    base_dir: Option<&Path>,
) -> Result<()> {
    let output = match app {
        Some(app) if args.app.is_none() => args.output.join(&app.name),
        _ => args.output.clone(),
    };
    let runtime = match &args.runtime {
        Some(path) => path.clone(),
        None => default_runtime()?,
    };
    let (flake, env, name, version, bin, gc_max_age_days, process_manager, update_url) = match app {
        Some(app) => {
            let base_dir = base_dir.context("internal error: missing manifest directory")?;
            let (flake, env) = app_source(app, base_dir)?;
            (
                flake,
                env,
                app.name.clone(),
                app.version.clone(),
                app.bin.clone(),
                app.gc_max_age_days.unwrap_or(args.gc_max_age_days),
                pick_process_manager(
                    app.process_manager.as_deref(),
                    args.process_manager.as_deref(),
                ),
                Some(app.update_base()),
            )
        }
        None => {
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
            let name = args
                .name
                .clone()
                .context("--name is required without --config")?;
            let bin = args
                .bin
                .clone()
                .context("--bin is required without --config")?;
            (
                flake,
                env,
                name,
                args.version.clone().unwrap_or_else(|| "0.1.0".to_string()),
                bin,
                args.gc_max_age_days,
                args.process_manager.clone(),
                args.update_url.clone(),
            )
        }
    };
    let opts = BuildOptions {
        flake,
        env,
        bin,
        name,
        version,
        runtime,
        output: output.clone(),
        gc_max_age_days,
        process_manager,
        licenses: Vec::new(),
        update_url,
        sign_with: sign,
        sbom_out: args.sbom.clone(),
        notices_out: args.notices.clone(),
        bwrap: args.bwrap.clone(),
        proot: args.proot.clone(),
    };
    let manifest = pack::build(&opts)?;
    eprintln!(
        "built {} {} -> {} ({} store paths, {} bytes manifest)",
        manifest.name,
        manifest.version,
        output.display(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn app(devenv: Option<&str>, flake: Option<&str>) -> config::App {
        config::App {
            name: "x".to_string(),
            version: "0.0.1".to_string(),
            domain: "x.example".to_string(),
            channels: vec!["stable".to_string()],
            devenv: devenv.map(str::to_string),
            flake: flake.map(str::to_string),
            bin: "bin/x".to_string(),
            process_manager: None,
            gc_max_age_days: None,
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

    #[test]
    fn devenv_path_resolves_against_manifest_dir() {
        let err = app_source(&app(Some("env"), None), Path::new("/base"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("/base/env"), "{err}");
    }

    #[test]
    fn absolute_devenv_path_is_unchanged() {
        let err = app_source(&app(Some("/abs/env"), None), Path::new("/base"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("/abs/env"), "{err}");
    }

    #[test]
    fn local_flake_path_resolves_against_manifest_dir() {
        let (flake, env) = app_source(&app(None, Some("./app#x")), Path::new("/base")).unwrap();
        assert_eq!(flake, "/base/./app#x");
        assert!(env.is_empty());
    }

    #[test]
    fn path_prefix_flake_resolves_against_manifest_dir() {
        let (flake, _) = app_source(&app(None, Some("path:./app")), Path::new("/base")).unwrap();
        assert_eq!(flake, "path:/base/./app");
    }

    #[test]
    fn registry_flake_is_unchanged() {
        let (flake, _) = app_source(&app(None, Some("nixpkgs#hello")), Path::new("/base")).unwrap();
        assert_eq!(flake, "nixpkgs#hello");
    }

    #[test]
    fn process_manager_prefers_app_value_and_falls_back_to_cli() {
        let app_pm = vec!["devenv".to_string(), "up".to_string()];
        let cli_pm = vec!["process-compose".to_string()];
        assert_eq!(
            pick_process_manager(Some(app_pm.as_slice()), Some(cli_pm.as_slice())),
            Some(app_pm.clone())
        );
        assert_eq!(
            pick_process_manager(None, Some(cli_pm.as_slice())),
            Some(cli_pm.clone())
        );
        assert_eq!(
            pick_process_manager(Some(app_pm.as_slice()), None),
            Some(app_pm)
        );
        assert_eq!(pick_process_manager(None, None), None);
    }
}
