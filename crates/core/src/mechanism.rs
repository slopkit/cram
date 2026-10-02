//! Userspace mechanism selection and command construction.
//!
//! The private store lives at a user-writable path but must appear at the
//! logical `/nix/store`. The only unprivileged, no-namespace-required way to do
//! that is path virtualization. We prefer `bwrap` (needs unprivileged user
//! namespaces) and fall back to `proot` (pure userspace), mirroring
//! nix-portable's ladder.

use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mechanism {
    Direct,
    Bwrap(PathBuf),
    Proot(PathBuf),
}

impl Mechanism {
    pub fn name(&self) -> &'static str {
        match self {
            Mechanism::Direct => "direct",
            Mechanism::Bwrap(_) => "bwrap",
            Mechanism::Proot(_) => "proot",
        }
    }
}

/// `(source, destination)` bind, e.g. private store path -> `/nix/store/<base>`.
pub type Bind = (String, String);

/// Choose a mechanism, preferring bwrap then proot, honoring env overrides.
pub fn detect() -> Mechanism {
    if let Ok(force) = std::env::var("CRAM_MECHANISM") {
        match force.as_str() {
            "direct" => return Mechanism::Direct,
            "bwrap" => {
                if let Some(path) = find_bwrap() {
                    return Mechanism::Bwrap(path);
                }
            }
            "proot" => {
                if let Some(path) = find_proot() {
                    return Mechanism::Proot(path);
                }
            }
            _ => {}
        }
    }
    if let Some(path) = find_bwrap() {
        if probe(&path, &["--dev-bind", "/", "/", "/bin/sh", "-c", "true"]) {
            return Mechanism::Bwrap(path);
        }
    }
    if let Some(path) = find_proot() {
        if probe(&path, &["-r", "/", "/bin/sh", "-c", "true"]) {
            return Mechanism::Proot(path);
        }
    }
    Mechanism::Direct
}

fn probe(program: &Path, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn find_bwrap() -> Option<PathBuf> {
    from_env("CRAM_BWRAP")
        .or_else(|| which("bwrap"))
        .or_else(|| bundled("bwrap"))
}

fn find_proot() -> Option<PathBuf> {
    from_env("CRAM_PROOT")
        .or_else(|| which("proot"))
        .or_else(|| bundled("proot"))
}

/// A helper binary extracted from the artifact into the data dir.
fn bundled(name: &str) -> Option<PathBuf> {
    let path = crate::store::bin_dir().ok()?.join(name);
    path.exists().then_some(path)
}

fn from_env(key: &str) -> Option<PathBuf> {
    let value = std::env::var_os(key)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    path.exists().then_some(path)
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Build the command that runs `argv` with the private store bound in.
pub fn build_command(mechanism: &Mechanism, binds: &[Bind], argv: &[String]) -> Result<Command> {
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("empty argv"))?;

    let mut command = match mechanism {
        Mechanism::Direct => Command::new(program),
        Mechanism::Bwrap(bwrap) => {
            let mut command = Command::new(bwrap);
            command.args(["--dev-bind", "/", "/"]);
            for (src, dst) in binds {
                command.args(["--bind", src, dst]);
            }
            command.arg("--").arg(program);
            command
        }
        Mechanism::Proot(proot) => {
            let mut command = Command::new(proot);
            command.args(["-r", "/"]);
            for (src, dst) in binds {
                command.arg("-b").arg(format!("{src}:{dst}"));
            }
            command.arg(program);
            command
        }
    };
    command.args(rest);

    if let Mechanism::Direct = mechanism {
        if !binds.is_empty() {
            bail!(
                "{} private store path(s) need virtualization but neither bwrap nor proot \
                 is usable on this host",
                binds.len()
            );
        }
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv() -> Vec<String> {
        vec![
            "/nix/store/abc-a/bin/tool".to_string(),
            "--flag".to_string(),
        ]
    }

    fn binds() -> Vec<Bind> {
        vec![(
            "/home/u/.local/share/cram/store/abc-a".to_string(),
            "/nix/store/abc-a".to_string(),
        )]
    }

    #[test]
    fn bwrap_command_binds_then_separates_program() {
        let mechanism = Mechanism::Bwrap(PathBuf::from("/usr/bin/bwrap"));
        let command = build_command(&mechanism, &binds(), &argv()).unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        let bind_pos = args.iter().position(|a| a == "--bind").unwrap();
        assert_eq!(args[bind_pos + 1], binds()[0].0);
        assert_eq!(args[bind_pos + 2], binds()[0].1);

        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[sep + 1], "/nix/store/abc-a/bin/tool");
        assert_eq!(args[sep + 2], "--flag");
    }

    #[test]
    fn proot_command_uses_colon_binds() {
        let mechanism = Mechanism::Proot(PathBuf::from("/usr/bin/proot"));
        let command = build_command(&mechanism, &binds(), &argv()).unwrap();
        let args: Vec<String> = command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args
            .iter()
            .any(|a| a == "/home/u/.local/share/cram/store/abc-a:/nix/store/abc-a"));
    }

    #[test]
    fn direct_with_binds_is_an_error() {
        let mechanism = Mechanism::Direct;
        assert!(build_command(&mechanism, &binds(), &argv()).is_err());
    }
}
