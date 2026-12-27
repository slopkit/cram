//! Signs artifacts with `ssh-keygen`. A key is an SSH private key file, or a
//! public key file whose private half is in the running ssh-agent (gpg-agent
//! offers gpg keys that way).

use anyhow::{bail, Context, Result};
use cram_core::sign;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where the signature of `artifact` is.
pub fn signature_path(artifact: &Path) -> PathBuf {
    let mut path = OsString::from(artifact);
    path.push(sign::SUFFIX);
    path.into()
}

/// Sign `artifact` into `<artifact>.sig`.
pub fn sign(key: &Path, artifact: &Path) -> Result<()> {
    // ssh-keygen asks before it replaces a file.
    remove_signature(artifact)?;
    ssh_keygen(
        Command::new("ssh-keygen")
            .args(["-q", "-Y", "sign", "-n", sign::NAMESPACE, "-f"])
            .arg(key)
            .arg(artifact),
    )
    .with_context(|| format!("signing {}", artifact.display()))?;
    Ok(())
}

pub fn remove_signature(artifact: &Path) -> Result<()> {
    let path = signature_path(artifact);
    match std::fs::remove_file(&path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
            Err(err).with_context(|| format!("removing {}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The public key of a key file, as an app pins it.
pub fn public_key(key: &Path) -> Result<String> {
    let text =
        std::fs::read_to_string(key).with_context(|| format!("reading key {}", key.display()))?;
    if let Ok(public) = sign::normalize_key(&text) {
        return Ok(public);
    }
    let public = ssh_keygen(Command::new("ssh-keygen").arg("-y").arg("-f").arg(key))
        .with_context(|| format!("reading key {}", key.display()))?;
    sign::normalize_key(&public)
}

/// The development key under `dir`, made on first use. Local builds sign with
/// it and pin it, so the update check runs without a production key on the
/// machine.
pub fn ensure_dev_key(dir: &Path) -> Result<PathBuf> {
    let key = dir.join("dev_ed25519");
    if key.exists() {
        return Ok(key);
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Made elsewhere and renamed, so a concurrent first run never reads half a
    // key. `public_key` needs only the private half.
    let work = tempfile::tempdir_in(dir)?;
    let new = work.path().join("key");
    ssh_keygen(
        Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "cram dev", "-f"])
            .arg(&new),
    )
    .context("making a development key")?;
    std::fs::rename(&new, &key).with_context(|| format!("installing {}", key.display()))?;
    Ok(key)
}

fn ssh_keygen(command: &mut Command) -> Result<String> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .context("running ssh-keygen (part of OpenSSH)")?;
    if !out.status.success() {
        bail!(
            "ssh-keygen failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_a_file_that_verifies_and_signs_it_again() {
        let dir = tempfile::tempdir().unwrap();
        let key = ensure_dev_key(&dir.path().join("keys")).unwrap();
        assert_eq!(ensure_dev_key(&dir.path().join("keys")).unwrap(), key);
        let public = public_key(&key).unwrap();
        let artifact = dir.path().join("app");
        for content in ["one", "two"] {
            std::fs::write(&artifact, content).unwrap();
            sign(&key, &artifact).unwrap();
            let signature = std::fs::read_to_string(signature_path(&artifact)).unwrap();
            sign::verify(
                std::slice::from_ref(&public),
                content.as_bytes(),
                &signature,
            )
            .unwrap();
        }
    }
}
