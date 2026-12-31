//! Build a self-extracting artifact from a flake.

use crate::artifact;
use crate::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, LicenseNotice, Manifest, ServicesSpec, StoreSpec,
    UpdateSpec, SCHEMA_VERSION, STANDARD_UNIVERSE,
};
use crate::nix;
use crate::payload::{self, BuiltPayload};
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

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
    /// Run the binary in place, without bwrap/proot. See [`check_relocatable`].
    pub relocatable: bool,
    pub licenses: Vec<LicenseNotice>,
    pub update_url: Option<String>,
    /// Public keys the app requires on its updates.
    pub trusted_keys: Vec<String>,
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
    if opts.relocatable {
        check_relocatable(Path::new(&binary_path))?;
    }
    let built = payload::build(&closure)?;
    let fingerprint = fingerprint(&opts.name, &opts.version, &built.entries);

    let manifest = Manifest {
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
            relocatable: opts.relocatable,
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
            trusted_keys: opts.trusted_keys.clone(),
        }),
    };

    let sbom = crate::sbom::build_sbom(&manifest)?;
    let notices = crate::sbom::build_notices(&manifest)?;
    if let Some(path) = &opts.sbom_out {
        std::fs::write(path, &sbom).with_context(|| format!("writing {}", path.display()))?;
    }
    if let Some(path) = &opts.notices_out {
        std::fs::write(path, &notices).with_context(|| format!("writing {}", path.display()))?;
    }

    let launcher = std::fs::read(&opts.runtime)
        .with_context(|| format!("cannot read runtime launcher {}", opts.runtime.display()))?;
    let compress = artifact::launcher_reads_zstd_mechanisms(&launcher);
    let mechanisms = mechanism_members(opts, compress)?;

    let zip = build_zip(&manifest, &built, &sbom, &notices, &mechanisms)?;
    let bytes = artifact::assemble(&launcher, &zip);
    artifact::write_artifact(&opts.output, &bytes)?;
    Ok(manifest)
}

/// The `bwrap` and `proot` members to embed, compressed for a launcher that
/// reads them that way.
///
/// A relocatable app runs in place and never starts either; only its process
/// manager (the `services` subcommand) runs under one. Without a process
/// manager they are dead weight in every download, so they are left out.
fn mechanism_members(opts: &BuildOptions, compress: bool) -> Result<Vec<(String, Vec<u8>)>> {
    let mut members = Vec::new();
    if opts.relocatable && opts.process_manager.is_none() {
        return Ok(members);
    }
    for (mechanism, path) in [
        (&artifact::BWRAP, &opts.bwrap),
        (&artifact::PROOT, &opts.proot),
    ] {
        let Some(path) = path else { continue };
        let binary = std::fs::read(path)
            .with_context(|| format!("reading {} {}", mechanism.name, path.display()))?;
        members.push(mechanism.pack(compress, &binary)?);
    }
    if !members.is_empty() && !compress {
        eprintln!(
            "note: launcher {} is from before cram compressed bwrap and proot; \
             storing them uncompressed",
            opts.runtime.display()
        );
    }
    Ok(members)
}

/// Refuse `relocatable` for a binary that needs `/nix/store` to start: a
/// script (its interpreter is a store path) or a dynamically linked ELF (its
/// loader and libraries are). Soft references, such as data paths compiled
/// into a static binary, cannot be told apart and are the author's call.
pub fn check_relocatable(binary: &Path) -> Result<()> {
    let bytes = std::fs::read(binary)
        .with_context(|| format!("reading {} to check relocatable", binary.display()))?;
    if bytes.starts_with(b"#!") {
        bail!(
            "`relocatable` needs a static executable, but {} is a script",
            binary.display()
        );
    }
    if let Some(interp) = elf_interpreter(&bytes)? {
        bail!(
            "`relocatable` needs a static executable, but {} is dynamically linked \
             (interpreter {interp})",
            binary.display()
        );
    }
    Ok(())
}

/// The `PT_INTERP` of a little-endian ELF64, or `None` for a static one.
fn elf_interpreter(bytes: &[u8]) -> Result<Option<String>> {
    const PT_INTERP: u32 = 3;
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" {
        bail!("not an ELF executable");
    }
    if bytes[4] != 2 || bytes[5] != 1 {
        bail!("only little-endian ELF64 executables are supported");
    }
    let u16_at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]) as usize;
    let u32_at = |o: usize| {
        let mut b = [0u8; 4];
        b.copy_from_slice(&bytes[o..o + 4]);
        u32::from_le_bytes(b)
    };
    let u64_at = |o: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&bytes[o..o + 8]);
        u64::from_le_bytes(b) as usize
    };
    let (phoff, phentsize, phnum) = (u64_at(0x20), u16_at(0x36), u16_at(0x38));
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if ph + 0x28 > bytes.len() {
            bail!("truncated ELF program headers");
        }
        if u32_at(ph) == PT_INTERP {
            let (off, size) = (u64_at(ph + 0x08), u64_at(ph + 0x20));
            let raw = bytes
                .get(off..off + size)
                .context("truncated ELF interpreter")?;
            let interp = String::from_utf8_lossy(raw)
                .trim_end_matches('\0')
                .to_string();
            return Ok(Some(interp));
        }
    }
    Ok(None)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal little-endian ELF64 header with no program headers: static.
    fn static_elf() -> Vec<u8> {
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2; // ELFCLASS64
        elf[5] = 1; // little-endian
        elf
    }

    /// Build options that name a `bwrap` and a `proot` to embed.
    fn options_with_mechanisms(
        dir: &Path,
        relocatable: bool,
        process_manager: Option<&[&str]>,
    ) -> BuildOptions {
        std::fs::write(dir.join("bwrap"), b"bwrap bytes").unwrap();
        std::fs::write(dir.join("proot"), b"proot bytes").unwrap();
        BuildOptions {
            flake: ".#app".to_string(),
            bin: "bin/app".to_string(),
            name: "app".to_string(),
            version: "1.0.0".to_string(),
            runtime: dir.join("cram-runtime"),
            output: dir.join("app"),
            gc_max_age_days: 30,
            process_manager: process_manager
                .map(|command| command.iter().map(|arg| arg.to_string()).collect()),
            relocatable,
            licenses: Vec::new(),
            update_url: None,
            trusted_keys: Vec::new(),
            sbom_out: None,
            notices_out: None,
            bwrap: Some(dir.join("bwrap")),
            proot: Some(dir.join("proot")),
            env: BTreeMap::new(),
        }
    }

    fn member_names(members: &[(String, Vec<u8>)]) -> Vec<&str> {
        members.iter().map(|(name, _)| name.as_str()).collect()
    }

    #[test]
    fn a_relocatable_app_embeds_no_mechanisms() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options_with_mechanisms(dir.path(), true, None);
        assert!(mechanism_members(&opts, true).unwrap().is_empty());
    }

    #[test]
    fn a_relocatable_app_with_a_process_manager_embeds_the_mechanisms() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options_with_mechanisms(dir.path(), true, Some(&["devenv", "up"]));
        let members = mechanism_members(&opts, true).unwrap();
        assert_eq!(
            member_names(&members),
            [artifact::BWRAP.zstd_member, artifact::PROOT.zstd_member]
        );
    }

    #[test]
    fn an_app_that_runs_under_a_mechanism_embeds_them() {
        let dir = tempfile::tempdir().unwrap();
        let opts = options_with_mechanisms(dir.path(), false, None);
        assert_eq!(
            member_names(&mechanism_members(&opts, true).unwrap()),
            [artifact::BWRAP.zstd_member, artifact::PROOT.zstd_member]
        );
        // For a launcher that reads only the raw members.
        assert_eq!(
            mechanism_members(&opts, false).unwrap(),
            [
                (
                    artifact::BWRAP.raw_member.to_string(),
                    b"bwrap bytes".to_vec()
                ),
                (
                    artifact::PROOT.raw_member.to_string(),
                    b"proot bytes".to_vec()
                ),
            ]
        );
    }

    #[test]
    fn relocatable_accepts_a_static_elf() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("app");
        std::fs::write(&bin, static_elf()).unwrap();
        check_relocatable(&bin).unwrap();
    }

    #[test]
    fn relocatable_refuses_a_dynamic_elf() {
        // This test binary is dynamically linked on the hosts cram builds on.
        let exe = std::env::current_exe().unwrap();
        let bytes = std::fs::read(&exe).unwrap();
        if elf_interpreter(&bytes).unwrap().is_none() {
            return; // a static test build has nothing to refuse
        }
        let err = check_relocatable(&exe).unwrap_err().to_string();
        assert!(err.contains("dynamically linked"), "{err}");
    }

    #[test]
    fn relocatable_refuses_a_script() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("app");
        std::fs::write(&bin, "#!/nix/store/x-bash/bin/bash\necho hi\n").unwrap();
        let err = check_relocatable(&bin).unwrap_err().to_string();
        assert!(err.contains("script"), "{err}");
    }
}
