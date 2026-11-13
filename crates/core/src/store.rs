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
    if let Some(dir) = std::env::var_os("CRAM_DATA_HOME") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
    }
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return Ok(PathBuf::from(dir));
        }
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

/// Extract any bundled mechanism binaries (bwrap/proot) next to the store so
/// they are available on hosts that have neither installed.
pub fn ensure_mechanisms(self_path: &Path) -> Result<()> {
    let dir = bin_dir()?;
    for (member, name) in [
        (artifact::BWRAP_MEMBER, "bwrap"),
        (artifact::PROOT_MEMBER, "proot"),
    ] {
        let target = dir.join(name);
        if target.exists() {
            continue;
        }
        let mut file = File::open(self_path)?;
        if !artifact::member_exists(&mut file, member)? {
            continue;
        }
        let bytes = artifact::read_member(&mut File::open(self_path)?, member)?;
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating bin dir {}", dir.display()))?;
        std::fs::write(&target, &bytes)
            .with_context(|| format!("writing bundled {}", target.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&target)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&target, perms)?;
        }
    }
    Ok(())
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

/// Payload entries that are neither in the system store nor completely
/// extracted into the private store.
pub fn missing_entries(manifest: &Manifest) -> Vec<&PayloadEntry> {
    let private_store = store_dir().ok();
    let db = db_path().ok();
    manifest
        .payload
        .iter()
        .filter(|entry| {
            if path_exists(Path::new(&entry.path)) {
                return false;
            }
            if let (Some(store), Some(base)) = (&private_store, path_basename(&entry.path)) {
                let target = store.join(base);
                if path_exists(&target) {
                    // A path that exists but is not registered is the debris
                    // of an interrupted extraction. Treat it as missing so the
                    // caller repairs it instead of trusting an empty directory.
                    if let Some(db) = &db {
                        if crate::db::is_registered(db, &entry.path, &entry.nar_hash)
                            .unwrap_or(false)
                        {
                            return false;
                        }
                    }
                }
            }
            true
        })
        .collect()
}

/// Whether extraction should (re)create `target`.
fn target_needs_extraction(db: &Path, target: &Path, entry: &PayloadEntry) -> bool {
    if !path_exists(target) {
        return true;
    }
    !crate::db::is_registered(db, &entry.path, &entry.nar_hash).unwrap_or(false)
}

/// Remove a store path or a stale extraction target, whatever its file type.
fn remove_store_path(path: &Path) -> Result<()> {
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

    let mut extracted = Vec::new();
    for entry in entries {
        let base = path_basename(&entry.path)
            .with_context(|| format!("store path `{}` has no basename", entry.path))?;
        let target = store.join(base);
        if !target_needs_extraction(&db, &target, entry) {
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
    fn nar_roundtrip_unpacks_into_target() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("hello.txt"), b"hi").unwrap();
        let mut encoder = nix_nar::Encoder::new(src.path()).unwrap();
        let mut nar = Vec::new();
        std::io::copy(&mut encoder, &mut nar).unwrap();

        let dest = tempfile::tempdir().unwrap();
        let target = dest.path().join("unpacked");
        let decoder = nix_nar::Decoder::new(std::io::Cursor::new(nar)).unwrap();
        decoder.unpack(&target).unwrap();

        let content = std::fs::read_to_string(target.join("hello.txt")).unwrap();
        assert_eq!(content, "hi");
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

        assert!(target_needs_extraction(&db, &target, &entry));
        crate::db::register_paths(&db, &[&entry]).unwrap();
        assert!(!target_needs_extraction(&db, &target, &entry));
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
