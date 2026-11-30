//! minisign signing and verification.
//!
//! We sign the manifest's `fingerprint` (a sha256 over name, version and the
//! payload's NAR hashes). Verifying that signature plus recomputing the
//! fingerprint binds the whole payload to a trusted key.

use anyhow::{bail, Context, Result};
use minisign::{PublicKey, PublicKeyBox, SecretKey, SecretKeyBox, SignatureBox};
use std::io::Cursor;
use std::path::Path;

/// Load an *unencrypted* minisign secret key.
fn load_secret_key(path: &Path) -> Result<SecretKey> {
    let contents = std::fs::read_to_string(path)
        .with_context(|| format!("reading minisign secret key {}", path.display()))?;
    let boxed = SecretKeyBox::from_string(&contents)
        .with_context(|| format!("parsing minisign secret key {}", path.display()))?;
    SecretKey::from_unencrypted_box(boxed)
        .context("only unencrypted minisign secret keys are supported")
}

/// Sign a fingerprint with a minisign secret key file.
pub fn sign_fingerprint(secret_key: &Path, fingerprint: &str) -> Result<String> {
    let sk = load_secret_key(secret_key)?;
    let pk = PublicKey::from_secret_key(&sk).ok();
    let signature = minisign::sign(
        pk.as_ref(),
        &sk,
        Cursor::new(fingerprint.as_bytes()),
        None,
        None,
    )
    .context("signing fingerprint")?;
    Ok(signature.to_string())
}

/// Generate an unencrypted minisign key pair for release signing.
pub fn generate_keypair(secret_path: &Path, public_path: &Path) -> Result<()> {
    let keypair = minisign::KeyPair::generate_unencrypted_keypair()
        .context("generating minisign key pair")?;
    let secret_box = keypair.sk.to_box(Some("cram signing key"))?;
    std::fs::write(secret_path, secret_box.into_string())
        .with_context(|| format!("writing {}", secret_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(secret_path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(secret_path, perms)?;
    }
    let public_box = keypair.pk.to_box()?;
    std::fs::write(public_path, public_box.into_string())
        .with_context(|| format!("writing {}", public_path.display()))?;
    Ok(())
}

/// The secret and public key paths of the development keypair under `dir`.
pub fn dev_key_paths(dir: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    (dir.join("dev.sec"), dir.join("dev.pub"))
}

/// Ensure a development keypair exists under `dir`, generating it on first
/// use, and return `(secret, public)` paths. Local builds sign with it and pin
/// its public key, so `update` verification stays fail-closed without a
/// production secret on the machine. An existing pair is never overwritten.
pub fn ensure_dev_keypair(dir: &Path) -> Result<(std::path::PathBuf, std::path::PathBuf)> {
    let (secret, public) = dev_key_paths(dir);
    if secret.exists() && public.exists() {
        return Ok((secret, public));
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    // Write to temporaries and rename, so a concurrent first run (two threads
    // starting `cram dev` together) never observes a half-written pair.
    let tmp_secret = dir.join(format!("dev.sec.{}.tmp", std::process::id()));
    let tmp_public = dir.join(format!("dev.pub.{}.tmp", std::process::id()));
    generate_keypair(&tmp_secret, &tmp_public)?;
    std::fs::rename(&tmp_public, &public)
        .with_context(|| format!("installing {}", public.display()))?;
    std::fs::rename(&tmp_secret, &secret)
        .with_context(|| format!("installing {}", secret.display()))?;
    Ok((secret, public))
}

/// The base64 public key corresponding to a secret key file.
pub fn public_key_of(secret_key: &Path) -> Result<String> {
    let sk = load_secret_key(secret_key)?;
    let pk = PublicKey::from_secret_key(&sk).context("deriving public key")?;
    Ok(pk.to_base64())
}

/// Verify a fingerprint against any of the given public keys.
pub fn verify_fingerprint(
    public_keys: &[String],
    fingerprint: &str,
    signature: &str,
) -> Result<()> {
    if public_keys.is_empty() {
        bail!("no public key provided to verify the signature");
    }
    let signature_box =
        SignatureBox::from_string(signature).context("malformed minisign signature")?;
    let mut last_error: Option<String> = None;
    for key in public_keys {
        let pk = PublicKeyBox::from_string(key)
            .and_then(|boxed| boxed.into_public_key())
            .or_else(|_| PublicKey::from_base64(key))
            .with_context(|| format!("invalid minisign public key `{key}`"))?;
        match minisign::verify(
            &pk,
            &signature_box,
            Cursor::new(fingerprint.as_bytes()),
            true,
            false,
            false,
        ) {
            Ok(()) => return Ok(()),
            Err(err) => last_error = Some(err.to_string()),
        }
    }
    bail!(
        "signature did not verify against any public key: {}",
        last_error.unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use minisign::KeyPair;

    fn write_unencrypted_keypair(dir: &Path) -> (std::path::PathBuf, String) {
        let kp = KeyPair::generate_unencrypted_keypair().unwrap();
        let sk_path = dir.join("key.sec");
        let sk_box = kp.sk.to_box(Some("test")).unwrap();
        std::fs::write(&sk_path, sk_box.into_string()).unwrap();
        (sk_path, kp.pk.to_base64())
    }

    #[test]
    fn signs_and_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let (sk, pk) = write_unencrypted_keypair(dir.path());
        let signature = sign_fingerprint(&sk, "sha256:abc").unwrap();
        verify_fingerprint(&[pk], "sha256:abc", &signature).unwrap();
    }

    #[test]
    fn rejects_tampered_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let (sk, pk) = write_unencrypted_keypair(dir.path());
        let signature = sign_fingerprint(&sk, "sha256:abc").unwrap();
        assert!(verify_fingerprint(&[pk], "sha256:tampered", &signature).is_err());
    }

    #[test]
    fn public_key_of_matches() {
        let dir = tempfile::tempdir().unwrap();
        let (sk, pk) = write_unencrypted_keypair(dir.path());
        assert_eq!(public_key_of(&sk).unwrap(), pk);
    }

    #[test]
    fn dev_keypair_is_created_once_and_signs() {
        let dir = tempfile::tempdir().unwrap();
        let keys = dir.path().join("keys");
        let (sk, pk_file) = ensure_dev_keypair(&keys).unwrap();
        assert!(sk.exists() && pk_file.exists());
        let first = std::fs::read(&sk).unwrap();

        // A second call reuses the pair instead of rotating it.
        let (sk2, _) = ensure_dev_keypair(&keys).unwrap();
        assert_eq!(sk2, sk);
        assert_eq!(std::fs::read(&sk).unwrap(), first);

        let pk = public_key_of(&sk).unwrap();
        let signature = sign_fingerprint(&sk, "sha256:abc").unwrap();
        verify_fingerprint(&[pk], "sha256:abc", &signature).unwrap();
    }
}
