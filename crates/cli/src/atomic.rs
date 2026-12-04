//! Atomic file replacement: stage a sibling file, then rename it into place, so
//! a reader (a server, a running `update`, a shim) never sees a half-written
//! file.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Write `bytes` to `path`, creating the parent directory if needed.
pub fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = staged(path)?;
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    install(&tmp, path)
}

/// Copy `src` to `dest` the same way.
pub fn copy(src: &Path, dest: &Path) -> Result<()> {
    let tmp = staged(dest)?;
    std::fs::copy(src, &tmp)
        .with_context(|| format!("copying {} to {}", src.display(), tmp.display()))?;
    install(&tmp, dest)
}

/// Hard-link `src` at `dest` (a pointer file that *is* the artifact), falling
/// back to a copy across filesystems.
pub fn link_or_copy(src: &Path, dest: &Path) -> Result<()> {
    let tmp = staged(dest)?;
    if std::fs::hard_link(src, &tmp).is_err() {
        std::fs::copy(src, &tmp)
            .with_context(|| format!("copying {} to {}", src.display(), tmp.display()))?;
    }
    install(&tmp, dest)
}

/// The sibling temp path a write stages through. The pid keeps two processes
/// writing into the same directory from staging over each other.
fn staged(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path
        .file_name()
        .context("path has no file name")?
        .to_string_lossy();
    Ok(dir.join(format!(".{name}.{}.tmp", std::process::id())))
}

fn install(tmp: &Path, path: &Path) -> Result<()> {
    std::fs::rename(tmp, path).with_context(|| format!("installing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_creates_the_parent_and_replaces_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/status.json");

        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"two");
        let left: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["status.json"], "the staging file is renamed away");
    }

    #[test]
    fn link_or_copy_installs_the_content_and_keeps_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("artifact");
        std::fs::write(&src, b"artifact bytes").unwrap();
        let dest = dir.path().join("pointers/channels/stable");

        link_or_copy(&src, &dest).unwrap();

        assert_eq!(std::fs::read(&dest).unwrap(), b"artifact bytes");
        assert_eq!(std::fs::read(&src).unwrap(), b"artifact bytes");
    }
}
