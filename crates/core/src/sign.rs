//! Checks update signatures. `cram build --sign` has `ssh-keygen -Y sign` write
//! one next to the artifact, over the whole file; this module only verifies, so
//! no signing code ships inside apps.

use anyhow::{Context, Result};
use ssh_key::{PublicKey, SshSig};

/// The `-n` of `ssh-keygen -Y sign`: a signature the same key made for another
/// purpose does not pass for a release.
pub const NAMESPACE: &str = "cram-release";
/// `ssh-keygen` appends this to the name of the file it signs.
pub const SUFFIX: &str = ".sig";

/// Require a signature over `artifact` by one of `keys` (OpenSSH format).
pub fn verify(keys: &[String], artifact: &[u8], signature: &str) -> Result<()> {
    let signature = SshSig::from_pem(signature).context("malformed signature")?;
    let keys = keys
        .iter()
        .map(|key| parse_key(key))
        .collect::<Result<Vec<_>>>()?;
    let trusted = keys
        .iter()
        .find(|key| key.key_data() == signature.public_key())
        .context("signed with a key that is not trusted")?;
    trusted
        .verify(NAMESPACE, artifact, &signature)
        .context("the signature does not match the file")
}

/// `key` as `<type> <base64>`, without its comment.
pub fn normalize_key(key: &str) -> Result<String> {
    Ok(PublicKey::from(parse_key(key)?.key_data().clone()).to_openssh()?)
}

fn parse_key(key: &str) -> Result<PublicKey> {
    PublicKey::from_openssh(key.trim())
        .with_context(|| format!("invalid public key `{}`", key.trim()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ssh_key::{private::Ed25519Keypair, HashAlg, LineEnding, PrivateKey};

    pub(crate) fn test_key(seed: u8) -> (PrivateKey, String) {
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]));
        let public = key.public_key().to_openssh().unwrap();
        (key, public)
    }

    pub(crate) fn test_sign(key: &PrivateKey, namespace: &str, data: &[u8]) -> String {
        key.sign(namespace, HashAlg::Sha512, data)
            .unwrap()
            .to_pem(LineEnding::LF)
            .unwrap()
    }

    #[test]
    fn accepts_only_a_trusted_key_the_right_purpose_and_the_same_bytes() {
        let (key, public) = test_key(1);
        let (_, other) = test_key(2);
        let signature = test_sign(&key, NAMESPACE, b"artifact");
        verify(std::slice::from_ref(&public), b"artifact", &signature).unwrap();
        verify(&[other.clone(), public.clone()], b"artifact", &signature).unwrap();

        assert!(verify(&[], b"artifact", &signature).is_err());
        assert!(verify(&[other], b"artifact", &signature).is_err());
        assert!(verify(std::slice::from_ref(&public), b"changed", &signature).is_err());
        assert!(verify(std::slice::from_ref(&public), b"artifact", "junk").is_err());
        let elsewhere = test_sign(&key, "git", b"artifact");
        assert!(verify(&[public], b"artifact", &elsewhere).is_err());
    }

    /// Made with OpenSSH: `printf hello > f; ssh-keygen -Y sign -n cram-release -f key f`.
    #[test]
    fn reads_what_ssh_keygen_writes() {
        let key = include_str!("../tests/data/ssh-keygen.pub");
        let signature = include_str!("../tests/data/ssh-keygen.sig");
        verify(&[key.to_string()], b"hello", signature).unwrap();
        assert!(verify(&[key.to_string()], b"hellO", signature).is_err());
        assert!(!normalize_key(key).unwrap().contains("a comment"));
    }
}
