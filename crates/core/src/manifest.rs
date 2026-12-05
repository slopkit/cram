//! The neutral contract between input adapters and the runtime.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: u32 = 1;
pub const STANDARD_UNIVERSE: &str = "standard";

/// Everything the runtime needs to materialize and launch an app.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub name: String,
    pub version: String,
    pub store: StoreSpec,
    pub payload: Vec<PayloadEntry>,
    pub binary: BinarySpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub services: Option<ServicesSpec>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub compat: Compat,
    /// sha256 over (name, version, sorted payload nar hashes). Gates re-extraction.
    pub fingerprint: String,
    pub gc: GcPolicy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub licenses: Vec<LicenseNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateSpec>,
    /// minisign signatures over `fingerprint`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signatures: Vec<String>,
    /// Base64 minisign public keys that produced `signatures` (informational;
    /// a verifier must supply its own trusted key).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signers: Vec<String>,
}

/// sha256 over name, version and the sorted payload NAR hashes.
pub fn fingerprint(name: &str, version: &str, entries: &[PayloadEntry]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    hasher.update(b"\0");
    hasher.update(version.as_bytes());
    let mut refs: Vec<&str> = entries.iter().map(|e| e.nar_hash.as_str()).collect();
    refs.sort_unstable();
    for r in refs {
        hasher.update(b"\0");
        hasher.update(r.as_bytes());
    }
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSpec {
    /// Update base, e.g. `https://<domain>/.well-known/cram`. The runtime
    /// appends `/channels/<name>` or `/versions/<version>`.
    pub base: String,
    /// minisign public key. When set, the fetched artifact must be signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoreSpec {
    /// v1 uses only the standard `/nix/store` universe.
    pub universe: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PayloadEntry {
    /// Absolute store path, e.g. `/nix/store/<hash>-hello-2.12.1`.
    pub path: String,
    pub nar_hash: String,
    pub nar_size: u64,
    /// Member name inside the appended ZIP archive.
    pub member: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinarySpec {
    /// Absolute path to the main executable.
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub argv: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// The binary runs from wherever its store path was extracted, with no
    /// bwrap/proot: it needs nothing at `/nix/store` (a static executable whose
    /// store references are optional data). Set by `relocatable = true` in
    /// cram.toml and checked at build time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relocatable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServicesSpec {
    /// External process manager argv, e.g. `["devenv", "up"]`.
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Compat {
    pub arch: String,
    pub glibc_min: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcPolicy {
    pub max_age_days: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LicenseNotice {
    pub name: String,
    pub spdx: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license_url: Option<String>,
}

impl Manifest {
    /// The set of store paths this artifact depends on.
    pub fn store_paths(&self) -> impl Iterator<Item = &str> {
        self.payload.iter().map(|p| p.path.as_str())
    }

    pub fn to_json_bytes_pretty(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec_pretty(self)?)
    }
}
