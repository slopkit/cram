//! Build a self-extracting artifact from a flake.

use crate::artifact;
use crate::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, LicenseNotice, Manifest, ServicesSpec, StoreSpec,
    UpdateSpec, SCHEMA_VERSION, STANDARD_UNIVERSE,
};
use crate::nix;
use crate::payload::{self, BuiltPayload};
use crate::sign;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct BuildOptions {
    pub flake: String,
    /// Path to the main executable, absolute or relative to the flake output.
    pub bin: String,
    pub name: String,
    pub version: String,
    /// Launcher ELF the payload is appended to.
    pub runtime: PathBuf,
    pub output: PathBuf,
    pub gc_max_age_days: u64,
    pub process_manager: Option<Vec<String>>,
    pub licenses: Vec<LicenseNotice>,
    pub update_url: Option<String>,
    /// minisign secret key used to sign the fingerprint.
    pub sign_with: Option<PathBuf>,
    /// Optional sidecar path for the generated CycloneDX SBOM.
    pub sbom_out: Option<PathBuf>,
    /// Optional sidecar path for the generated third-party notices.
    pub notices_out: Option<PathBuf>,
    /// Static `bwrap` binary to embed.
    pub bwrap: Option<PathBuf>,
    /// Static `proot` binary to embed.
    pub proot: Option<PathBuf>,
    /// App environment to capture into the manifest.
    pub env: BTreeMap<String, String>,
}

pub fn build(opts: &BuildOptions) -> Result<Manifest> {
    if !opts.runtime.exists() {
        bail!("runtime launcher {} does not exist", opts.runtime.display());
    }

    let top = nix::realize(&opts.flake)?;
    let closure = nix::closure(&top)?;
    let binary_path = resolve_binary(&top, &opts.bin)?;
    let built = payload::build(&closure)?;
    let fingerprint = fingerprint(&opts.name, &opts.version, &built.entries);

    let mut manifest = Manifest {
        schema_version: SCHEMA_VERSION,
        name: opts.name.clone(),
        version: opts.version.clone(),
        store: StoreSpec {
            universe: STANDARD_UNIVERSE.to_string(),
        },
        payload: built.entries.clone(),
        binary: BinarySpec {
            path: binary_path,
            argv: Vec::new(),
            cwd: None,
        },
        services: opts
            .process_manager
            .clone()
            .map(|command| ServicesSpec { command }),
        env: opts.env.clone(),
        compat: Compat {
            arch: std::env::consts::ARCH.to_string(),
            glibc_min: "2.17".to_string(),
        },
        fingerprint,
        gc: GcPolicy {
            max_age_days: opts.gc_max_age_days,
        },
        licenses: opts.licenses.clone(),
        update: opts.update_url.clone().map(|base| UpdateSpec {
            base,
            public_key: None,
        }),
        signatures: Vec::new(),
        signers: Vec::new(),
    };

    if let Some(secret_key) = &opts.sign_with {
        let signature = sign::sign_fingerprint(secret_key, &manifest.fingerprint)?;
        let public_key = sign::public_key_of(secret_key)?;
        manifest.signatures.push(signature);
        manifest.signers.push(public_key.clone());
        if let Some(update) = manifest.update.as_mut() {
            update.public_key = Some(public_key);
        }
    }

    let sbom = crate::sbom::build_sbom(&manifest)?;
    let notices = crate::sbom::build_notices(&manifest)?;
    if let Some(path) = &opts.sbom_out {
        std::fs::write(path, &sbom).with_context(|| format!("writing {}", path.display()))?;
    }
    if let Some(path) = &opts.notices_out {
        std::fs::write(path, &notices).with_context(|| format!("writing {}", path.display()))?;
    }

    let mut mechanisms: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(path) = &opts.bwrap {
        mechanisms.push((
            artifact::BWRAP_MEMBER.to_string(),
            std::fs::read(path).with_context(|| format!("reading bwrap {}", path.display()))?,
        ));
    }
    if let Some(path) = &opts.proot {
        mechanisms.push((
            artifact::PROOT_MEMBER.to_string(),
            std::fs::read(path).with_context(|| format!("reading proot {}", path.display()))?,
        ));
    }

    let zip = build_zip(&manifest, &built, &sbom, &notices, &mechanisms)?;
    let launcher = std::fs::read(&opts.runtime)
        .with_context(|| format!("cannot read runtime launcher {}", opts.runtime.display()))?;
    let bytes = artifact::assemble(&launcher, &zip);
    artifact::write_artifact(&opts.output, &bytes)?;
    Ok(manifest)
}

/// Resolve `--bin` to an absolute path: absolute as-is, otherwise relative to
/// the flake's top-level output.
fn resolve_binary(top: &str, bin: &str) -> Result<String> {
    if bin.starts_with('/') {
        return Ok(bin.to_string());
    }
    let joined = format!(
        "{}/{}",
        top.trim_end_matches('/'),
        bin.trim_start_matches('/')
    );
    if !std::path::Path::new(&joined).exists() {
        bail!("binary `{bin}` not found in flake output (looked for {joined})");
    }
    Ok(joined)
}

fn build_zip(
    manifest: &Manifest,
    built: &BuiltPayload,
    sbom: &str,
    notices: &str,
    mechanisms: &[(String, Vec<u8>)],
) -> Result<Vec<u8>> {
    use zip::write::SimpleFileOptions;
    use zip::CompressionMethod;

    let cursor = Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    // Payload members are already zstd-compressed, so store them verbatim.
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);

    writer.start_file(artifact::MANIFEST_MEMBER, stored)?;
    writer.write_all(&manifest.to_json_bytes_pretty()?)?;

    for (member, data) in &built.blobs {
        writer.start_file(member.as_str(), stored)?;
        writer.write_all(data)?;
    }

    writer.start_file(artifact::SBOM_MEMBER, stored)?;
    writer.write_all(sbom.as_bytes())?;
    writer.start_file(artifact::NOTICES_MEMBER, stored)?;
    writer.write_all(notices.as_bytes())?;
    for (member, data) in mechanisms {
        writer.start_file(member.as_str(), stored)?;
        writer.write_all(data)?;
    }

    let cursor = writer.finish()?;
    Ok(cursor.into_inner())
}
