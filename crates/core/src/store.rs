//! A user-level Nix store under the XDG data directory.
//!
//! On a host without a system `/nix/store`, the runtime extracts the embedded
//! NARs here and presents them at the logical `/nix/store` via `bwrap`/`proot`.
//! The store is written as a real Nix store (schema v10 DB) so paths can be
//! shared between apps and, where a system Nix exists, inspected with Nix.

use crate::artifact;
use crate::manifest::{Manifest, PayloadEntry};
use anyhow::{Context, Result};
use std::fs::File;
use std::path::{Path, PathBuf};

/// `$CRAM_DATA_HOME`, then `$XDG_DATA_HOME`, then `$HOME/.local/share`.
pub fn data_home() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("CRAM_DATA_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".local/share"))
}

/// Root of all cram-managed state, e.g. `~/.local/share/cram`.
pub fn root() -> Result<PathBuf> {
    Ok(data_home()?.join("cram"))
}

/// The private store directory, e.g. `.../cram/store`.
pub fn store_dir() -> Result<PathBuf> {
    Ok(root()?.join("store"))
}

/// Nix state directory for the private store, e.g. `.../cram/var/nix`.
pub fn state_dir() -> Result<PathBuf> {
    Ok(root()?.join("var/nix"))
}

/// SQLite database path for the private store.
pub fn db_path() -> Result<PathBuf> {
    Ok(state_dir()?.join("db/db.sqlite"))
}

/// Directory holding extracted helper binaries (bundled bwrap/proot).
pub fn bin_dir() -> Result<PathBuf> {
    Ok(root()?.join("bin"))
}

/// Build log directory Nix writes to. It lives outside `/nix/store` and
/// `/nix/var/nix`, so the private-store binds do not cover it; `NIX_LOG_DIR`
/// points Nix here in private-store mode.
pub fn log_dir() -> Result<PathBuf> {
    Ok(root()?.join("var/log/nix"))
}

/// Whether the app should see the private store as `/nix/store` instead of
/// individual payload paths bound into the system store.
///
/// A host with a system store keeps using it: the payload paths are bound in,
/// and Nix-aware apps (devenv embeds libnix) use the host store or daemon.
/// Without one, the whole private store is bound at `/nix/store` and its state
/// at `/nix/var/nix`, which gives an embedded Nix a writable store.
///
/// `CRAM_PRIVATE_STORE` forces the private side and `CRAM_SYSTEM_STORE` forces
/// the system side, for hosts whose layout is unusual or for testing.
pub fn private_store_requested() -> bool {
    if std::env::var_os("CRAM_PRIVATE_STORE").is_some() {
        return true;
    }
    if std::env::var_os("CRAM_SYSTEM_STORE").is_some() {
        return false;
    }
    !Path::new("/nix/store").is_dir()
}

/// Create the private store and its Nix state directory.
pub fn ensure_store_dirs() -> Result<()> {
    let store = store_dir()?;
    std::fs::create_dir_all(&store)
        .with_context(|| format!("creating private store {}", store.display()))?;
    let state = state_dir()?;
    std::fs::create_dir_all(state.join("db"))
        .with_context(|| format!("creating state dir {}", state.display()))?;
    let log = log_dir()?;
    std::fs::create_dir_all(&log).with_context(|| format!("creating log dir {}", log.display()))?;
    Ok(())
}

/// Bind the whole private store at `/nix/store` and its state at
/// `/nix/var/nix`, so an embedded Nix can read the payload and write new paths.
pub fn private_store_binds() -> Result<Vec<(String, String)>> {
    ensure_store_dirs()?;
    Ok(vec![
        (
            store_dir()?.to_string_lossy().into_owned(),
            "/nix/store".to_string(),
        ),
        (
            state_dir()?.to_string_lossy().into_owned(),
            "/nix/var/nix".to_string(),
        ),
    ])
}

/// Extract any bundled mechanism binaries (bwrap/proot) next to the store so
/// they are available on hosts that have neither installed.
///
/// An artifact older than the extracted binary keeps it; a newer artifact
/// replaces it. Without the check a bundled upgrade (a fixed proot, say) would
/// never be used, because the first extraction lives forever.
pub fn ensure_mechanisms(self_path: &Path) -> Result<()> {
    let dir = bin_dir()?;
    let artifact_mtime = std::fs::metadata(self_path)
        .and_then(|meta| meta.modified())
        .ok();
    // Opened once, and only when something has to be extracted: opening
    // reads the whole archive.
    let mut archive = None;
    for mechanism in artifact::BUNDLED_MECHANISMS {
        let target = dir.join(mechanism.name);
        if is_current(&target, artifact_mtime) {
            continue;
        }
        let archive = match &mut archive {
            Some(archive) => archive,
            None => archive.insert(artifact::open_archive(&mut File::open(self_path)?)?),
        };
        let Some(binary) = mechanism.read(archive)? else {
            continue;
        };
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating bin dir {}", dir.display()))?;
        install_executable(&dir, mechanism.name, &binary)?;
    }
    Ok(())
}

/// Write `bytes` as the executable `dir/name`, so that the name only ever
/// refers to a complete file.
///
/// The file is written beside the target, flushed to disk, and renamed over
/// it: a run that is killed, a full disk, or a power cut leaves the old file
/// or none, never a truncated mechanism that every later start would execute.
/// The staging name holds the process id, because the bin directory is shared
/// by every cram app and two first runs can extract at the same time.
fn install_executable(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let target = dir.join(name);
    let staging = dir.join(format!(".tmp-{name}-{}", std::process::id()));
    let written = (|| -> Result<()> {
        let mut file = File::create(&staging)?;
        file.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = written {
        let _ = std::fs::remove_file(&staging);
        return Err(err).with_context(|| format!("writing bundled {}", staging.display()));
    }
    std::fs::rename(&staging, &target)
        .with_context(|| format!("installing bundled {}", target.display()))
}

/// Whether an extracted mechanism still matches the artifact it came from.
/// A missing target, or one older than the artifact, is re-extracted.
fn is_current(target: &Path, artifact_mtime: Option<std::time::SystemTime>) -> bool {
    let Some(artifact_mtime) = artifact_mtime else {
        return false;
    };
    std::fs::metadata(target)
        .and_then(|meta| meta.modified())
        .map(|target_mtime| target_mtime >= artifact_mtime)
        .unwrap_or(false)
}

/// Whether a store path is present, without following symlinks.
///
/// A store path can itself be a symlink (e.g. a `-man` output pointing at its
/// real path). When only the logical `/nix/store` is absent, such a symlink
/// dangles, so `Path::exists()` would wrongly report it missing and re-extract
/// it over the existing link.
pub(crate) fn path_exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Where a store path really is on this host: the system `/nix/store` copy when
/// there is one, otherwise its copy in the private store. A relocatable binary
/// runs from here, with no bwrap/proot to map the private store in.
pub fn real_path(store_path: &str) -> Result<PathBuf> {
    real_path_in(&store_dir()?, store_path)
}

fn real_path_in(private_store: &Path, store_path: &str) -> Result<PathBuf> {
    if path_exists(Path::new(store_path)) {
        return Ok(PathBuf::from(store_path));
    }
    let rest = store_path
        .strip_prefix("/nix/store/")
        .with_context(|| format!("{store_path} is not under /nix/store"))?;
    Ok(private_store.join(rest))
}

/// Payload entries that are neither in the system store nor completely
/// extracted into the private store.
pub fn missing_entries(manifest: &Manifest) -> Vec<&PayloadEntry> {
    let store = store_dir().ok();
    let db = open_store_db();
    manifest
        .payload
        .iter()
        .filter(|entry| {
            if path_exists(Path::new(&entry.path)) {
                return false;
            }
            needs_extraction(store.as_deref(), db.as_ref(), entry)
        })
        .collect()
}

/// Payload entries that are not completely extracted into the private store,
/// regardless of what the system store has. Used in private-store mode, where
/// the app sees only the private store.
pub fn private_missing_entries(manifest: &Manifest) -> Vec<&PayloadEntry> {
    let store = store_dir().ok();
    let db = open_store_db();
    manifest
        .payload
        .iter()
        .filter(|entry| needs_extraction(store.as_deref(), db.as_ref(), entry))
        .collect()
}

/// The store DB, or `None` when it cannot be opened. Callers treat that as "no
/// path is registered": they re-extract rather than trust a store they cannot
/// read.
fn open_store_db() -> Option<crate::db::StoreDb> {
    let path = db_path().ok()?;
    crate::db::StoreDb::open(&path).ok().flatten()
}

/// Whether an entry still has to be extracted into the private store.
///
/// A path counts as present only when the private-store target exists *and* the
/// store DB records it with the manifest's hash: a directory left by a killed
/// extraction has no row, so it is repaired instead of trusted. A caller
/// without a resolvable store or DB path treats the entry as missing, and
/// `missing_entries` layers the system-store shortcut on top.
fn needs_extraction(
    store: Option<&Path>,
    db: Option<&crate::db::StoreDb>,
    entry: &PayloadEntry,
) -> bool {
    let (Some(store), Some(base)) = (store, path_basename(&entry.path)) else {
        return true;
    };
    let Some(db) = db else {
        return true;
    };
    let target = store.join(base);
    if !path_exists(&target) {
        return true;
    }
    !db.is_registered(&entry.path, &entry.nar_hash)
        .unwrap_or(false)
}

/// Remove a store path or a stale extraction target, whatever its file type.
pub(crate) fn remove_store_path(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path)
            .with_context(|| format!("removing stale store directory {}", path.display()))?,
        Ok(_) => std::fs::remove_file(path)
            .with_context(|| format!("removing stale store path {}", path.display()))?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", path.display())),
    }
    Ok(())
}

fn path_basename(path: &str) -> Option<&str> {
    path.rsplit('/').next().filter(|s| !s.is_empty())
}

/// Check a decompressed NAR against a `sha256-<base64>` SRI hash.
fn nar_hash_matches(nar: &[u8], expected_sri: &str) -> bool {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(nar);
    let actual = format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    );
    actual == expected_sri
}

/// Extract the given entries from the artifact ZIP into the private store and
/// register them in the store DB. Returns the number of paths newly extracted.
pub fn extract(zip_bytes: &[u8], entries: &[&PayloadEntry]) -> Result<usize> {
    if entries.is_empty() {
        return Ok(0);
    }
    let store = store_dir()?;
    let state = state_dir()?;
    std::fs::create_dir_all(&store)
        .with_context(|| format!("creating private store {}", store.display()))?;
    std::fs::create_dir_all(state.join("db"))
        .with_context(|| format!("creating state dir {}", state.display()))?;

    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes.to_vec()))
        .context("embedded payload is not a valid ZIP")?;
    let db = db_path()?;
    let store_db = crate::db::StoreDb::open(&db).ok().flatten();

    let mut extracted = Vec::new();
    for entry in entries {
        let base = path_basename(&entry.path)
            .with_context(|| format!("store path `{}` has no basename", entry.path))?;
        let target = store.join(base);
        if !needs_extraction(Some(&store), store_db.as_ref(), entry) {
            continue;
        }
        // A partial target from a killed run must not survive as a directory
        // that later looks complete. Unpack beside it, then rename atomically.
        remove_store_path(&target)?;
        let temp = store.join(format!(".tmp-{base}-{}", std::process::id()));
        remove_store_path(&temp)?;

        let mut member = archive
            .by_name(&entry.member)
            .with_context(|| format!("payload member `{}` is missing", entry.member))?;
        let mut compressed = Vec::with_capacity(entry.nar_size as usize);
        std::io::Read::read_to_end(&mut member, &mut compressed)?;
        let nar = zstd::decode_all(&compressed[..])
            .with_context(|| format!("decompressing {}", entry.member))?;
        if !nar_hash_matches(&nar, &entry.nar_hash) {
            anyhow::bail!(
                "payload hash mismatch for {}: the embedded NAR does not match its manifest hash",
                entry.path
            );
        }
        let decoder = nix_nar::Decoder::new(std::io::Cursor::new(nar))?;
        if let Err(err) = decoder.unpack(&temp) {
            let _ = remove_store_path(&temp);
            return Err(err).with_context(|| {
                format!("unpacking NAR for {} into {}", entry.path, target.display())
            });
        }
        std::fs::rename(&temp, &target).with_context(|| {
            format!(
                "moving extracted NAR for {} from {} to {}",
                entry.path,
                temp.display(),
                target.display()
            )
        })?;
        extracted.push(entry.path.clone());
    }

    crate::db::register_paths(&db, entries)
        .context("registering extracted paths in the store DB")?;
    Ok(extracted.len())
}

/// Verify every embedded NAR against its manifest hash without extracting.
pub fn verify_payload(zip_bytes: &[u8], entries: &[&PayloadEntry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes.to_vec()))
        .context("embedded payload is not a valid ZIP")?;
    for entry in entries {
        let mut member = archive
            .by_name(&entry.member)
            .with_context(|| format!("payload member `{}` is missing", entry.member))?;
        let mut compressed = Vec::with_capacity(entry.nar_size as usize);
        std::io::Read::read_to_end(&mut member, &mut compressed)?;
        let nar = zstd::decode_all(&compressed[..])
            .with_context(|| format!("decompressing {}", entry.member))?;
        if !nar_hash_matches(&nar, &entry.nar_hash) {
            anyhow::bail!("payload hash mismatch for {}", entry.path);
        }
    }
    Ok(())
}

/// Paths (as they should appear at the logical `/nix/store`) that live in the
/// private store and therefore need binding.
pub fn private_binds(entries: &[&PayloadEntry]) -> Result<Vec<(String, String)>> {
    private_binds_in(&store_dir()?, entries)
}

fn private_binds_in(store: &Path, entries: &[&PayloadEntry]) -> Result<Vec<(String, String)>> {
    let mut binds = Vec::new();
    for entry in entries {
        let base = match path_basename(&entry.path) {
            Some(b) => b,
            None => continue,
        };
        let src = store.join(base);
        // A store path can be a dangling symlink (its target is bound
        // separately); the sandbox mechanisms cannot bind a broken link, so
        // follow symlinks here and skip it.
        if src.exists() {
            binds.push((
                src.to_string_lossy().into_owned(),
                format!("/nix/store/{base}"),
            ));
        }
    }
    Ok(binds)
}

/// `bin` directories (as seen inside the sandbox at `/nix/store/<base>/bin`)
/// for payload entries that provide one, in either the system or private
/// store. Used to build the child `PATH`.
pub fn payload_bin_dirs(private_store: &Path, entries: &[&PayloadEntry]) -> Vec<String> {
    let mut dirs = Vec::new();
    for entry in entries {
        let path = entry.path.trim_end_matches('/');
        let logical_bin = format!("{path}/bin");
        let base = path.rsplit('/').next().unwrap_or_default();
        let in_system = Path::new(&logical_bin).is_dir();
        let in_private = private_store.join(base).join("bin").is_dir();
        if in_system || in_private {
            dirs.push(logical_bin);
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str) -> PayloadEntry {
        PayloadEntry {
            path: path.to_string(),
            nar_hash: "sha256-ignored".to_string(),
            nar_size: 0,
            member: String::new(),
            references: Vec::new(),
        }
    }

    #[test]
    fn real_path_prefers_the_system_store_then_the_private_one() {
        let private = Path::new("/home/u/.local/share/cram/store");
        let missing = "/nix/store/00000000000000000000000000000000-cram-test/bin/app";
        assert_eq!(
            real_path_in(private, missing).unwrap(),
            private.join("00000000000000000000000000000000-cram-test/bin/app")
        );
        let present = tempfile::tempdir().unwrap();
        let present = present.path().to_string_lossy().into_owned();
        assert_eq!(
            real_path_in(private, &present).unwrap(),
            PathBuf::from(&present)
        );
        assert!(real_path_in(private, "/opt/not-a-store-path").is_err());
    }

    #[test]
    fn extracted_mechanism_is_current_only_when_at_least_as_new_as_the_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("proot");
        std::fs::write(&target, b"old").unwrap();

        let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert!(!is_current(&target, Some(newer)));

        let older = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        assert!(is_current(&target, Some(older)));
        assert!(!is_current(&target, None));
        assert!(!is_current(&dir.path().join("missing"), Some(older)));
    }

    #[test]
    fn private_binds_only_cover_existing_paths() {
        let store = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(store.path().join("aaa-a")).unwrap();
        let present = entry("/nix/store/aaa-a");
        let absent = entry("/nix/store/bbb-b");

        let binds = private_binds_in(store.path(), &[&present, &absent]).unwrap();
        assert_eq!(binds.len(), 1);
        assert_eq!(binds[0].1, "/nix/store/aaa-a");
    }

    #[test]
    fn dangling_symlink_store_path_is_present_but_not_bound() {
        let store = tempfile::tempdir().unwrap();
        let link = store.path().join("aaa-a");
        std::os::unix::fs::symlink("/nix/store/real-target", &link).unwrap();

        // `exists()` follows the link and reports false; presence must not.
        assert!(!link.exists());
        assert!(path_exists(&link));

        // Extraction treats it as present, but it is not a bindable source.
        let link_entry = entry("/nix/store/aaa-a");
        let binds = private_binds_in(store.path(), &[&link_entry]).unwrap();
        assert!(binds.is_empty());
    }

    #[test]
    fn an_unregistered_target_is_re_extracted() {
        use base64::Engine as _;

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let target = dir.path().join("aaa-a");
        std::fs::create_dir_all(&target).unwrap();

        let hash = format!(
            "sha256-{}",
            base64::engine::general_purpose::STANDARD.encode([9u8; 32])
        );
        let entry = PayloadEntry {
            path: "/nix/store/aaa-a".to_string(),
            nar_hash: hash,
            nar_size: 1,
            member: "payload/aaa-a.nar.zst".to_string(),
            references: Vec::new(),
        };

        assert!(needs_extraction(Some(dir.path()), None, &entry));
        crate::db::register_paths(&db, &[&entry]).unwrap();
        let store_db = crate::db::StoreDb::open(&db)
            .unwrap()
            .expect("registering paths creates the DB");
        assert!(!needs_extraction(Some(dir.path()), Some(&store_db), &entry));
    }

    #[test]
    fn remove_store_path_handles_directories_and_absent_paths() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("partial");
        std::fs::create_dir_all(target.join("lib")).unwrap();
        remove_store_path(&target).unwrap();
        assert!(!path_exists(&target));
        remove_store_path(&target).unwrap();
    }

    #[test]
    fn payload_bin_dirs_use_private_store_and_skip_entries_without_bin() {
        let private = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(private.path().join("abc-tool/bin")).unwrap();
        std::fs::create_dir_all(private.path().join("def-data/share")).unwrap();

        let with_bin = entry("/nix/store/abc-tool");
        let without = entry("/nix/store/def-data");
        let dirs = payload_bin_dirs(private.path(), &[&with_bin, &without]);

        assert_eq!(dirs, vec!["/nix/store/abc-tool/bin".to_string()]);
    }
}
