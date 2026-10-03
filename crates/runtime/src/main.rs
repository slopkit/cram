//! The launcher binary. Its payload is appended by `cram build`;
//! when run as a bare binary it reads its own artifact and executes the app.

use anyhow::{bail, Context, Result};
use cram_core::{
    artifact, gc, manifest::Manifest, mechanism, roots, store, update, update::UpdateOptions,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn main() {
    if let Err(err) = run() {
        eprintln!("cram: {err:#}");
        std::process::exit(1);
    }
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
        Some("update") => return update::run(&self_path, &manifest, &UpdateOptions::default()),
        Some("gc") => return run_gc(&manifest, &extra[1..]),
        Some("notices") => return print_member(&self_path, artifact::NOTICES_MEMBER),
        Some("sbom") => return print_member(&self_path, artifact::SBOM_MEMBER),
        Some("services") => {
            let services = manifest
                .services
                .as_ref()
                .context("this app does not define a process manager")?;
            store::ensure_mechanisms(&self_path)?;
            let mechanism = mechanism::detect();
            return exec(&services.command, &manifest, &mechanism);
        }
        _ => {}
    }

    store::ensure_mechanisms(&self_path)?;
    let mechanism = mechanism::detect();
    prepare_store(&manifest, &mechanism)?;
    roots::write_root(&manifest)?;
    spawn_background_gc(&self_path, &manifest);

    let mut argv = vec![manifest.binary.path.clone()];
    argv.extend(extra);
    exec(&argv, &manifest, &mechanism)
}

/// Print an embedded ZIP member (notices, SBOM) to stdout.
fn print_member(self_path: &Path, member: &str) -> Result<()> {
    let mut file = File::open(self_path)?;
    let bytes = artifact::read_member(&mut file, member)?;
    print!("{}", String::from_utf8_lossy(&bytes));
    Ok(())
}

/// Extract missing paths into the private store so they can be bound in.
fn prepare_store(manifest: &Manifest, mechanism: &mechanism::Mechanism) -> Result<()> {
    let missing = store::missing_entries(manifest);
    if missing.is_empty() {
        return Ok(());
    }
    if *mechanism == mechanism::Mechanism::Direct {
        bail!(
            "{} store path(s) are missing from the system store and no userspace \
             mechanism (bwrap/proot) is available to virtualize the private store",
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
    let background = std::env::var_os("CRAM_BACKGROUND").is_some();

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
    if background {
        // Nothing else to do; this process was spawned solely for the sweep.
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

fn exec(argv: &[String], manifest: &Manifest, mechanism: &mechanism::Mechanism) -> Result<()> {
    let all: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
    let binds = store::private_binds(&all)?;

    let mut command = mechanism::build_command(mechanism, &binds, argv)?;
    command.envs(build_env(manifest));

    if let Some(cwd) = &manifest.binary.cwd {
        command.current_dir(cwd);
    }

    if std::env::var_os("CRAM_DEBUG").is_some() {
        eprintln!(
            "cram: mechanism={} binds={} argv={:?}",
            mechanism.name(),
            binds.len(),
            argv
        );
    }

    let err = command.exec();
    bail!("failed to exec {:?}: {err}", argv.first())
}

fn build_env(manifest: &Manifest) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = BTreeMap::new();
    let entries: Vec<&cram_core::manifest::PayloadEntry> = manifest.payload.iter().collect();
    let mut path_entries: Vec<String> = match store::store_dir() {
        Ok(private_store) => store::payload_bin_dirs(&private_store, &entries),
        Err(_) => Vec::new(),
    };
    if let Ok(existing) = std::env::var("PATH") {
        path_entries.push(existing);
    }
    env.insert("PATH".to_string(), path_entries.join(":"));
    for (k, v) in &manifest.env {
        env.insert(k.clone(), v.clone());
    }
    env
}
