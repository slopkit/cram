//! `cram build`: turn a flake or devenv project into one or more artifacts.

use crate::config;
use crate::{manifest_base_dir, read_pubkey, resolve_local_path, resolve_sign_path, signing};
use anyhow::{bail, Context, Result};
use clap::Args;
use cram_core::pack::{self, BuildOptions};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Args, Default)]
pub(crate) struct BuildArgs {
    /// Flake installable whose default output is the app closure.
    #[arg(long, conflicts_with = "devenv")]
    pub(crate) flake: Option<String>,
    /// Pack a devenv project's environment instead of a flake.
    #[arg(long, value_name = "DIR", conflicts_with = "flake")]
    pub(crate) devenv: Option<PathBuf>,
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
    pub(crate) config: Option<PathBuf>,
    /// With --config, build only this app.
    #[arg(long, requires = "config")]
    pub(crate) app: Option<String>,
    /// Main executable, absolute or relative to the flake output (e.g. bin/hello).
    #[arg(long, required_unless_present = "config")]
    pub(crate) bin: Option<String>,
    #[arg(long, required_unless_present = "config")]
    pub(crate) name: Option<String>,
    /// Defaults to `0.1.0` for a single `--flake`/`--devenv` build.
    #[arg(long)]
    pub(crate) version: Option<String>,
    #[arg(short, long)]
    pub(crate) output: PathBuf,
    /// Launcher ELF to append the payload to. Defaults to `cram-runtime`
    /// next to this executable, or $CRAM_RUNTIME.
    #[arg(long)]
    pub(crate) runtime: Option<PathBuf>,
    /// GC paths unused for more than this many days.
    #[arg(long, default_value_t = 30)]
    pub(crate) gc_max_age_days: u64,
    /// External process-manager command, e.g. --process-manager devenv up.
    #[arg(long, value_delimiter = ' ', num_args = 1..)]
    pub(crate) process_manager: Option<Vec<String>>,
    /// URL (file:// or http(s)://) a newer artifact can be fetched from on `update`.
    #[arg(long)]
    pub(crate) update_url: Option<String>,
    /// Run the binary in place, without bwrap/proot (static executables only).
    #[arg(long)]
    pub(crate) relocatable: bool,
    /// SSH key file to sign the artifact with (into `<output>.sig`), or the
    /// public key of one in the running ssh-agent. The app then refuses updates
    /// that are not signed with it.
    #[arg(long)]
    pub(crate) sign: Option<PathBuf>,
    /// Another SSH public key (a `.pub` file or the key itself) that updates may
    /// be signed with. Repeatable. With --config, set `[project] trusted_keys`.
    #[arg(long = "trusted-key", conflicts_with = "config")]
    pub(crate) trusted_keys: Vec<String>,
    /// Also write the CycloneDX SBOM to this path (it is always embedded).
    #[arg(long)]
    pub(crate) sbom: Option<PathBuf>,
    /// Also write third-party notices to this path (always embedded).
    #[arg(long)]
    pub(crate) notices: Option<PathBuf>,
    /// Static `bwrap` binary to embed (built via `nix-build nix/mechanisms.nix -A bwrap`).
    #[arg(long)]
    pub(crate) bwrap: Option<PathBuf>,
    /// Static `proot` binary to embed (built via `nix-build nix/mechanisms.nix -A proot`).
    #[arg(long)]
    pub(crate) proot: Option<PathBuf>,
}

pub(crate) fn build(args: BuildArgs) -> Result<()> {
    match &args.config {
        Some(path) => build_from_config(&args, path),
        None => {
            let trusted = args
                .trusted_keys
                .iter()
                .map(|key| read_pubkey(key))
                .collect::<Result<Vec<_>>>()?;
            build_one(&args, None, args.sign.as_deref(), &trusted, None, None)
        }
    }
}

/// Build every selected app from a `cram.toml` manifest. With `--app`, a single
/// app is written to `-o` (a file); otherwise every app is written to
/// `<output-dir>/<app-name>`.
fn build_from_config(args: &BuildArgs, path: &Path) -> Result<()> {
    let cfg = config::load(path)?;
    let base_dir = manifest_base_dir(path);
    let selected: Vec<&config::App> = match &args.app {
        Some(name) => vec![config::find_app(&cfg, name, path)?],
        // `config::load` rejects a manifest with no apps.
        None => cfg.apps.iter().collect(),
    };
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
        build_one(
            args,
            Some(app),
            sign.as_deref(),
            &cfg.project.trusted_keys,
            Some(&base_dir),
            None,
        )?;
    }
    Ok(())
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

/// The per-app inputs a build takes, resolved from either one `[[app]]` in
/// `cram.toml` or the single `--flake`/`--devenv` flags.
struct ResolvedApp {
    flake: String,
    env: BTreeMap<String, String>,
    name: String,
    version: String,
    bin: String,
    gc_max_age_days: u64,
    process_manager: Option<Vec<String>>,
    update_url: Option<String>,
    relocatable: bool,
}

/// Resolve the app-specific half of `BuildOptions`: source, identity, GC age,
/// process manager and update base. The launcher, output path, signing and
/// sidecars come straight from the command line.
fn resolve_app(
    args: &BuildArgs,
    app: Option<&config::App>,
    base_dir: Option<&Path>,
    version_override: Option<&str>,
) -> Result<ResolvedApp> {
    match app {
        Some(app) => {
            let base_dir = base_dir.context("internal error: missing manifest directory")?;
            let (flake, env) = app_source(app, base_dir)?;
            Ok(ResolvedApp {
                flake,
                env,
                name: app.name.clone(),
                version: version_override
                    .map(str::to_string)
                    .unwrap_or_else(|| app.version.clone()),
                bin: app.bin.clone(),
                gc_max_age_days: app.gc_max_age_days.unwrap_or(args.gc_max_age_days),
                process_manager: pick_process_manager(
                    app.process_manager.as_deref(),
                    args.process_manager.as_deref(),
                ),
                update_url: Some(app.update_base()),
                relocatable: app.relocatable,
            })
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
            Ok(ResolvedApp {
                flake,
                env,
                name: args
                    .name
                    .clone()
                    .context("--name is required without --config")?,
                version: args.version.clone().unwrap_or_else(|| "0.1.0".to_string()),
                bin: args
                    .bin
                    .clone()
                    .context("--bin is required without --config")?,
                gc_max_age_days: args.gc_max_age_days,
                process_manager: args.process_manager.clone(),
                update_url: args.update_url.clone(),
                relocatable: args.relocatable,
            })
        }
    }
}

/// Build one artifact: either a single `--flake`/`--devenv` build (when `app`
/// is `None`) or one app from `--config`.
pub(crate) fn build_one(
    args: &BuildArgs,
    app: Option<&config::App>,
    sign: Option<&Path>,
    trusted_keys: &[String],
    base_dir: Option<&Path>,
    version_override: Option<&str>,
) -> Result<()> {
    let output = match app {
        Some(app) if args.app.is_none() => args.output.join(&app.name),
        _ => args.output.clone(),
    };
    let runtime = match &args.runtime {
        Some(path) => path.clone(),
        None => default_runtime()?,
    };
    let resolved = resolve_app(args, app, base_dir, version_override)?;
    let opts = BuildOptions {
        flake: resolved.flake,
        env: resolved.env,
        bin: resolved.bin,
        name: resolved.name,
        version: resolved.version,
        runtime,
        output: output.clone(),
        gc_max_age_days: resolved.gc_max_age_days,
        process_manager: resolved.process_manager,
        relocatable: resolved.relocatable,
        licenses: Vec::new(),
        update_url: resolved.update_url,
        trusted_keys: pinned_keys(sign, trusted_keys)?,
        sbom_out: args.sbom.clone(),
        notices_out: args.notices.clone(),
        bwrap: args.bwrap.clone(),
        proot: args.proot.clone(),
    };
    let manifest = pack::build(&opts)?;
    match sign {
        Some(key) => signing::sign(key, &output)?,
        None => signing::remove_signature(&output)?,
    }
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

/// The keys the app requires on its updates: the one that signs this build and
/// the `trusted` ones. None without a signing key: whoever ships an unsigned
/// app would lock it out of its next unsigned update.
fn pinned_keys(sign: Option<&Path>, trusted: &[String]) -> Result<Vec<String>> {
    let Some(key) = sign else {
        if !trusted.is_empty() {
            eprintln!(
                "cram: warning: not signing, so this build takes updates without a signature"
            );
        }
        return Ok(Vec::new());
    };
    let mut keys = vec![signing::public_key(key)?];
    for key in trusted {
        let key = cram_core::sign::normalize_key(key)?;
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Ok(keys)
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
            domain: Some("x.example".to_string()),
            update_url: None,
            channels: vec!["stable".to_string()],
            devenv: devenv.map(str::to_string),
            flake: flake.map(str::to_string),
            bin: "bin/x".to_string(),
            process_manager: None,
            gc_max_age_days: None,
            version_files: Vec::new(),
            relocatable: false,
        }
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
    fn resolve_app_names_every_field_a_build_consumes() {
        let mut source = app(None, Some("./app#x"));
        source.process_manager = Some(vec!["devenv".to_string(), "up".to_string()]);
        let resolved = resolve_app(
            &BuildArgs {
                gc_max_age_days: 30,
                ..Default::default()
            },
            Some(&source),
            Some(Path::new("/base")),
            Some("9.9.9"),
        )
        .unwrap();

        assert_eq!(resolved.flake, "/base/./app#x");
        assert_eq!(resolved.name, "x");
        assert_eq!(resolved.version, "9.9.9");
        assert_eq!(resolved.bin, "bin/x");
        assert_eq!(resolved.gc_max_age_days, 30);
        assert_eq!(
            resolved.process_manager,
            Some(vec!["devenv".to_string(), "up".to_string()])
        );
        assert_eq!(
            resolved.update_url.as_deref(),
            Some("https://x.example/.well-known/cram")
        );
        assert!(resolved.env.is_empty());
    }

    #[test]
    fn resolve_app_defaults_for_a_single_flag_build() {
        let args = BuildArgs {
            flake: Some("nixpkgs#hello".into()),
            name: Some("hello".into()),
            bin: Some("bin/hello".into()),
            update_url: Some("https://x/.well-known/cram".into()),
            gc_max_age_days: 7,
            ..Default::default()
        };
        let resolved = resolve_app(&args, None, None, None).unwrap();

        assert_eq!(resolved.version, "0.1.0");
        assert_eq!(resolved.gc_max_age_days, 7);
        assert_eq!(
            resolved.update_url.as_deref(),
            Some("https://x/.well-known/cram")
        );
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
