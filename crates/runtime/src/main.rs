//! The launcher binary. Its payload is appended by `cram build`;
//! when run as a bare binary it reads its own artifact and executes the app.

mod supervise;

use anyhow::{bail, Context, Result};
use cram_core::{
    artifact, gc,
    manifest::Manifest,
    mechanism, roots,
    settings::{self, Ref, Settings},
    store, update,
    update::UpdateOptions,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() {
    exit_on_panic();
    cram_core::http::install_crypto_provider();
    if let Err(err) = run() {
        eprintln!("cram: {err:#}");
        std::process::exit(1);
    }
}

/// The release launcher is built with `panic = "abort"` (profile `launcher` in
/// Cargo.toml). Left alone, a panic would then end in SIGABRT and a core dump:
/// `app info | head -1` is enough, `println!` panics on the closed pipe. So
/// print the message as always and leave with the exit code a panicking Rust
/// program has.
fn exit_on_panic() {
    let print = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        print(info);
        std::process::exit(101);
    }));
}

fn run() -> Result<()> {
    let self_path = std::env::current_exe().context("cannot resolve current executable")?;
    let manifest = artifact::read_manifest_from_self()?;
    let args: Vec<String> = std::env::args().collect();
    let extra: Vec<String> = args.into_iter().skip(1).collect();

    match extra.first().map(String::as_str) {
        Some("info") => {
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            return Ok(());
        }
        Some("update") => {
            let invocation = parse_update_args(&extra[1..])?;
            if let Some(new_settings) = &invocation.settings {
                settings::save(&manifest.name, new_settings)?;
            }
            return update::run(&self_path, &manifest, &invocation.options);
        }
        Some("channel") => return run_channel(&manifest, &extra[1..]),
        Some("gc") => return run_gc(&manifest, &extra[1..]),
        Some("notices") => return print_member(&self_path, artifact::NOTICES_MEMBER),
        Some("sbom") => return print_member(&self_path, artifact::SBOM_MEMBER),
        Some("services") => {
            let services = manifest
                .services
                .as_ref()
                .context("this app does not define a process manager")?;
            store::ensure_mechanisms(&self_path)?;
            let private_store = store::private_store_requested();
            let mechanism = choose_mechanism(&manifest, private_store)?;
            prepare_store(&manifest, mechanism.virtualizes(), private_store)?;
            return exec(
                &services.command,
                &manifest,
                &mechanism,
                &self_path,
                private_store,
                false,
            );
        }
        _ => {}
    }

    let private_store = store::private_store_requested();
    // A relocatable binary needs nothing at /nix/store, so it runs from its
    // real location with no mechanism: nothing it starts inherits a sandbox or
    // proot's tracer.
    let in_place = manifest.binary.relocatable;
    let mechanism = if in_place {
        // Nor does it look for bwrap/proot in the artifact: `cram build` leaves
        // them out, and looking reads the whole archive again on every start.
        mechanism::Mechanism::Direct
    } else {
        store::ensure_mechanisms(&self_path)?;
        choose_mechanism(&manifest, private_store)?
    };
    prepare_store(
        &manifest,
        in_place || mechanism.virtualizes(),
        private_store,
    )?;
    roots::write_root(&manifest)?;
    if !private_store {
        // An embedded Nix writes paths that cram's roots do not cover; the
        // background sweep would eventually delete a live environment.
        spawn_background_gc(&self_path, &manifest);
    }

    let mut argv = vec![manifest.binary.path.clone()];
    argv.extend(extra);
    exec(
        &argv,
        &manifest,
        &mechanism,
        &self_path,
        private_store,
        in_place,
    )
}

/// The mechanism to run the app under. When the host's `/nix/store` already
/// holds every payload path and the private store holds none of them, there is
/// nothing to bind, so the app runs directly instead of in a sandbox that would
/// add nothing. That also keeps proot (a ptrace tracer) away from apps that
/// trace their own children, which break under it. `CRAM_MECHANISM` still
/// forces a mechanism.
fn choose_mechanism(manifest: &Manifest, private_store: bool) -> Result<mechanism::Mechanism> {
    if !private_store
        && std::env::var_os("CRAM_MECHANISM").is_none()
        && store::missing_entries(manifest).is_empty()
    {
        let all: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
        if store::private_binds(&all)?.is_empty() {
            return Ok(mechanism::Mechanism::Direct);
        }
    }
    Ok(mechanism::detect(private_store))
}

/// The parsed `update` flags: options to run with and the ref to persist first.
struct UpdateInvocation {
    options: UpdateOptions,
    settings: Option<Settings>,
}

/// Consume the value for `flag`. A `-`-prefixed token is the next flag, not a
/// value, so it is reported as a missing value rather than swallowed.
fn flag_value<'a>(iter: &mut std::slice::Iter<'a, String>, flag: &str) -> Result<&'a str> {
    let value = iter
        .next()
        .with_context(|| format!("{flag} requires a value"))?;
    if value.starts_with('-') {
        bail!("{flag} requires a value");
    }
    if value.is_empty() {
        bail!("{flag} requires a non-empty value");
    }
    Ok(value)
}

/// Parse the arguments after `update`. `--channel` and `--version` each clear
/// the other, so the last one wins and fully determines the persisted ref.
fn parse_update_args(args: &[String]) -> Result<UpdateInvocation> {
    let mut channel: Option<String> = None;
    let mut version: Option<String> = None;
    let mut skip_signature = false;

    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--channel" => {
                let value = flag_value(&mut iter, "--channel")?;
                channel = Some(value.to_string());
                version = None;
            }
            "--version" => {
                let value = flag_value(&mut iter, "--version")?;
                version = Some(value.to_string());
                channel = None;
            }
            "--skip-signature" => skip_signature = true,
            other => bail!("unknown update flag: {other}"),
        }
    }

    let reference = match (channel.as_ref(), version.as_ref()) {
        (_, Some(version)) => Some(Ref::Version(version.clone())),
        (Some(channel), None) => Some(Ref::Channel(channel.clone())),
        (None, None) => None,
    };
    let settings = if reference.is_some() {
        Some(Settings { channel, version })
    } else {
        None
    };

    Ok(UpdateInvocation {
        options: UpdateOptions {
            reference,
            skip_signature,
        },
        settings,
    })
}

/// `app channel` prints the effective ref; `app channel <name>` pins a channel
/// (clearing any version) first, then prints the saved name. A `-`-prefixed
/// first argument is treated as an unknown flag, not a channel name.
fn run_channel(manifest: &Manifest, args: &[String]) -> Result<()> {
    match parse_channel_arg(args)? {
        Some(name) => {
            settings::save(
                &manifest.name,
                &Settings {
                    channel: Some(name.to_string()),
                    version: None,
                },
            )?;
            println!("{name}");
            note_env_override(name);
        }
        None => {
            let reference = settings::load(&manifest.name)?.reference();
            println!("{}", reference_label(&reference));
        }
    }
    Ok(())
}

fn parse_channel_arg(args: &[String]) -> Result<Option<&str>> {
    match args.first() {
        None => Ok(None),
        Some(name) if name.starts_with('-') => bail!("unknown channel flag: {name}"),
        Some(name) => Ok(Some(name)),
    }
}

/// Warn when an environment override means the app will not actually track the
/// channel that was just saved.
fn note_env_override(saved_channel: &str) {
    if let Ok(version) = std::env::var("CRAM_VERSION") {
        if !version.is_empty() {
            eprintln!("cram: note: CRAM_VERSION={version} overrides the saved channel");
            return;
        }
    }
    if let Ok(channel) = std::env::var("CRAM_CHANNEL") {
        if !channel.is_empty() && channel != saved_channel {
            eprintln!("cram: note: CRAM_CHANNEL={channel} overrides the saved channel");
        }
    }
}

fn reference_label(reference: &Ref) -> &str {
    match reference {
        Ref::Channel(name) | Ref::Version(name) => name,
    }
}

/// Print an embedded ZIP member (notices, SBOM) to stdout.
fn print_member(self_path: &Path, member: &str) -> Result<()> {
    let mut file = File::open(self_path)?;
    let bytes = artifact::read_member(&mut file, member)?;
    print!("{}", String::from_utf8_lossy(&bytes));
    Ok(())
}

/// Extract missing paths into the private store so they can be bound in, or
/// run from there in place. `usable` says whether an extracted path can be
/// used at all: bound in by a mechanism, or run in place.
fn prepare_store(manifest: &Manifest, usable: bool, private_store: bool) -> Result<()> {
    if private_store {
        store::ensure_store_dirs()?;
    }
    let missing = if private_store {
        store::private_missing_entries(manifest)
    } else {
        store::missing_entries(manifest)
    };
    if missing.is_empty() {
        return Ok(());
    }
    if !usable {
        bail!(
            "{} store path(s) are missing from the private store and no userspace \
             mechanism (bwrap/proot) is available to virtualize it",
            missing.len()
        );
    }
    let self_path = std::env::current_exe().context("cannot resolve current executable")?;
    let mut file = File::open(&self_path)?;
    let zip = artifact::read_zip_bytes(&mut file)?;
    let count = store::extract(&zip, &missing)?;
    if std::env::var_os("CRAM_QUIET").is_none() {
        eprintln!(
            "cram: extracted {count} store path(s) into {}",
            store::store_dir()?.display()
        );
    }
    Ok(())
}

fn run_gc(manifest: &Manifest, args: &[String]) -> Result<()> {
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let quiet = args.iter().any(|a| a == "--quiet");

    let db = store::db_path()?;
    if !db.exists() {
        if !quiet {
            eprintln!("cram: no private store yet; nothing to collect");
        }
        return Ok(());
    }
    let roots = roots::read_roots()?;
    let plan = gc::plan(&db, &roots, manifest.gc.max_age_days, now_secs())?;

    if !quiet {
        eprintln!(
            "cram: gc live={} reclaimable={} (max-age {}d){}",
            plan.live.len(),
            plan.delete.len(),
            manifest.gc.max_age_days,
            if dry_run { " [dry-run]" } else { "" }
        );
        for path in &plan.delete {
            eprintln!("  - {path}");
        }
    }
    if !dry_run {
        let removed = gc::apply(&db, &store::store_dir()?, &plan)?;
        if !quiet {
            eprintln!("cram: removed {removed} store path(s)");
        }
    }
    Ok(())
}

/// Best-effort background sweep, throttled to once per day.
fn spawn_background_gc(self_path: &Path, manifest: &Manifest) {
    if manifest.gc.max_age_days == 0 {
        return;
    }
    if std::env::var_os("CRAM_BACKGROUND").is_some() || std::env::var_os("CRAM_GC_OFF").is_some() {
        return;
    }
    let Ok(root) = store::root() else { return };
    if std::fs::create_dir_all(&root).is_err() {
        return;
    }
    let stamp = root.join("gc.last");
    if let Ok(meta) = std::fs::metadata(&stamp) {
        if let Ok(modified) = meta.modified() {
            if SystemTime::now()
                .duration_since(modified)
                .map(|d| d < Duration::from_secs(86_400))
                .unwrap_or(false)
            {
                return;
            }
        }
    }
    // Touch the stamp first so concurrent launches do not stampede.
    if std::fs::write(&stamp, now_secs().to_string()).is_err() {
        return;
    }
    let _ = Command::new(self_path)
        .arg("gc")
        .arg("--quiet")
        .env("CRAM_BACKGROUND", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn exec(
    argv: &[String],
    manifest: &Manifest,
    mechanism: &mechanism::Mechanism,
    self_path: &Path,
    private_store: bool,
    in_place: bool,
) -> Result<()> {
    let real_argv;
    let argv = if in_place {
        let mut rewritten = argv.to_vec();
        rewritten[0] = store::real_path(&argv[0])?.display().to_string();
        real_argv = rewritten;
        &real_argv[..]
    } else {
        argv
    };
    let binds = if in_place {
        Vec::new()
    } else if private_store {
        store::private_store_binds()?
    } else {
        let all: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
        store::private_binds(&all)?
    };

    let env = build_env(manifest, self_path, private_store, in_place)?;
    let build = |info_fd| -> Result<Command> {
        let mut command = mechanism::build_command(mechanism, &binds, argv, info_fd)?;
        command.envs(env);
        if let Some(cwd) = &manifest.binary.cwd {
            command.current_dir(cwd);
        }
        Ok(command)
    };

    if std::env::var_os("CRAM_DEBUG").is_some() {
        eprintln!(
            "cram: mechanism={} store={} binds={} argv={:?}",
            mechanism.name(),
            match (in_place, private_store) {
                (true, _) => "in-place",
                (false, true) => "private",
                (false, false) => "system",
            },
            binds.len(),
            argv
        );
    }

    if mechanism.virtualizes() {
        std::process::exit(supervise::run(mechanism, build)?);
    }
    let err = build(None)?.exec();
    bail!("failed to exec {:?}: {err}", argv.first())
}

fn build_env(
    manifest: &Manifest,
    self_path: &Path,
    private_store: bool,
    in_place: bool,
) -> Result<BTreeMap<String, String>> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let entries: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
    let mut path_entries: Vec<String> = match store::store_dir() {
        Ok(private_store) => store::payload_bin_dirs(&private_store, &entries),
        Err(_) => Vec::new(),
    };
    if in_place {
        // Nothing maps the private store at /nix/store, so point at the copies.
        path_entries = path_entries
            .iter()
            .map(|dir| store::real_path(dir).map(|p| p.display().to_string()))
            .collect::<Result<_>>()?;
    }
    if let Ok(existing) = std::env::var("PATH") {
        path_entries.push(existing);
    }
    env.insert("PATH".to_string(), path_entries.join(":"));
    env.insert("CRAM_SELF".to_string(), self_path.display().to_string());

    if private_store && !in_place {
        // An embedded Nix (devenv links libnix) opens the store in process. Give
        // it the private store that is bound at /nix/store, no daemon, and no
        // sandbox: nested namespaces are unavailable where cram uses proot.
        env.insert("NIX_REMOTE".to_string(), "local".to_string());
        let mut config = String::from("sandbox = false\nbuild-users-group =\n");
        if let Ok(user) = std::env::var("NIX_CONFIG") {
            config.push_str(&user);
            config.push('\n');
        }
        env.insert("NIX_CONFIG".to_string(), config);
        // Build logs go to /nix/var/log/nix, outside both binds.
        env.insert(
            "NIX_LOG_DIR".to_string(),
            store::log_dir()?.display().to_string(),
        );
        if std::env::var_os("NIX_SSL_CERT_FILE").is_none() {
            for candidate in [
                "/etc/ssl/certs/ca-certificates.crt",
                "/etc/ssl/certs/ca-bundle.crt",
            ] {
                if Path::new(candidate).is_file() {
                    env.insert("NIX_SSL_CERT_FILE".to_string(), candidate.to_string());
                    break;
                }
            }
        }
    }

    for (k, v) in &manifest.env {
        env.insert(k.clone(), v.clone());
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn manifest() -> Manifest {
        use cram_core::manifest::{BinarySpec, Compat, GcPolicy, StoreSpec, SCHEMA_VERSION};
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: "demo".into(),
            version: "1".into(),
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
            fingerprint: "fp".into(),
            gc: GcPolicy { max_age_days: 30 },
            licenses: Vec::new(),
            update: None,
        }
    }

    #[test]
    fn build_env_sets_cram_self_to_the_artifact_path() {
        let env = build_env(&manifest(), Path::new("/hello"), false, false).unwrap();
        assert_eq!(env.get("CRAM_SELF").map(String::as_str), Some("/hello"));
        assert!(!env.contains_key("NIX_REMOTE"));
    }

    #[test]
    fn private_store_env_forces_a_local_unsandboxed_nix() {
        let env = build_env(&manifest(), Path::new("/hello"), true, false).unwrap();
        assert_eq!(env.get("NIX_REMOTE").map(String::as_str), Some("local"));
        let config = env.get("NIX_CONFIG").map(String::as_str).unwrap();
        assert!(config.contains("sandbox = false"));
        assert!(config.contains("build-users-group ="));
    }

    #[test]
    fn channel_flag_builds_reference_and_settings() {
        let parsed = parse_update_args(&args(&["--channel", "beta"])).unwrap();
        assert_eq!(parsed.options.reference, Some(Ref::Channel("beta".into())));
        assert!(!parsed.options.skip_signature);
        assert_eq!(
            parsed.settings,
            Some(Settings {
                channel: Some("beta".into()),
                version: None,
            })
        );
    }

    #[test]
    fn last_ref_flag_wins_and_clears_the_other() {
        let parsed =
            parse_update_args(&args(&["--channel", "beta", "--version", "1.2.3"])).unwrap();
        assert_eq!(parsed.options.reference, Some(Ref::Version("1.2.3".into())));
        assert_eq!(
            parsed.settings,
            Some(Settings {
                channel: None,
                version: Some("1.2.3".into()),
            })
        );

        let parsed =
            parse_update_args(&args(&["--version", "1.2.3", "--channel", "beta"])).unwrap();
        assert_eq!(parsed.options.reference, Some(Ref::Channel("beta".into())));
        assert_eq!(
            parsed.settings,
            Some(Settings {
                channel: Some("beta".into()),
                version: None,
            })
        );
    }

    #[test]
    fn skip_signature_alone_leaves_ref_to_settings() {
        let parsed = parse_update_args(&args(&["--skip-signature"])).unwrap();
        assert!(parsed.options.skip_signature);
        assert_eq!(parsed.options.reference, None);
        assert_eq!(parsed.settings, None);
    }

    #[test]
    fn bad_update_flags_error() {
        assert!(parse_update_args(&args(&["--channel"])).is_err());
        assert!(parse_update_args(&args(&["--version"])).is_err());
        assert!(parse_update_args(&args(&["--bogus"])).is_err());
    }

    #[test]
    fn flag_value_cannot_be_another_flag() {
        assert!(parse_update_args(&args(&["--channel", "--skip-signature"])).is_err());
        assert!(parse_update_args(&args(&["--version", "--skip-signature"])).is_err());
        assert!(parse_update_args(&args(&["--channel", "--version", "1.2.3"])).is_err());
    }

    #[test]
    fn flag_value_cannot_be_empty() {
        assert!(parse_update_args(&args(&["--channel", ""])).is_err());
        assert!(parse_update_args(&args(&["--version", ""])).is_err());
    }

    #[test]
    fn channel_arg_rejects_flags_and_accepts_names() {
        assert_eq!(parse_channel_arg(&args(&[])).unwrap(), None);
        assert_eq!(parse_channel_arg(&args(&["beta"])).unwrap(), Some("beta"));
        assert!(parse_channel_arg(&args(&["--help"])).is_err());
    }

    #[test]
    fn reference_label_is_the_name() {
        assert_eq!(reference_label(&Ref::Channel("beta".into())), "beta");
        assert_eq!(reference_label(&Ref::Version("1.2.3".into())), "1.2.3");
    }
}
