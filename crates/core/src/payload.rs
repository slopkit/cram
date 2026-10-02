//! Turn a realized closure into the embedded payload: one zstd-compressed NAR
//! per store path, plus the index the runtime uses to extract only what is
//! missing.

use crate::manifest::PayloadEntry;
use crate::nix::{self, ClosureEntry};
use anyhow::{Context, Result};

/// zstd level used for embedded NARs. High level for size, fast to decode.
pub const ZSTD_LEVEL: i32 = 19;

pub struct BuiltPayload {
    pub entries: Vec<PayloadEntry>,
    /// `(zip member name, compressed bytes)` in a stable order.
    pub blobs: Vec<(String, Vec<u8>)>,
}

/// Store-path basename, e.g. `abc123-hello-2.12.3`.
fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn build(closure: &[ClosureEntry]) -> Result<BuiltPayload> {
    let mut entries = Vec::with_capacity(closure.len());
    let mut blobs = Vec::with_capacity(closure.len());

    for entry in closure {
        let nar = nix::dump_path(&entry.path)
            .with_context(|| format!("dumping NAR for {}", entry.path))?;
        let compressed = zstd::encode_all(&nar[..], ZSTD_LEVEL)
            .with_context(|| format!("compressing NAR for {}", entry.path))?;
        let member = format!("payload/{}.nar.zst", basename(&entry.path));
        entries.push(PayloadEntry {
            path: entry.path.clone(),
            nar_hash: entry.nar_hash.clone(),
            nar_size: entry.nar_size,
            member: member.clone(),
            references: entry.references.clone(),
        });
        blobs.push((member, compressed));
    }

    // Stable ordering so artifacts are reproducible.
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    blobs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(BuiltPayload { entries, blobs })
}
