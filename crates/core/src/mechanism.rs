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
    /// Whether it can make private-store paths appear at `/nix/store`.
    pub fn virtualizes(&self) -> bool {
        !matches!(self, Mechanism::Direct)
    }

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

/// The logical store root every payload path lives under.
const STORE_ROOT: &str = "/nix/store";

/// Choose a mechanism, preferring bwrap then proot, honoring env overrides.
///
/// `private_store` is true when the whole private store is bound at
/// `/nix/store`. bwrap can only do that when the host already has a
/// `/nix/store` directory to mount over; on a host without one, proot is the
/// only option (it can create the virtual path itself).
pub fn detect(private_store: bool) -> Mechanism {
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
        let can_bind_store = !private_store || Path::new(STORE_ROOT).is_dir();
        // Probe with the same mount layout `build_command` uses. A host whose
        // `/nix/store` is root-owned rejects the bind destinations without the
        // overlay, and a host that restricts unprivileged user namespaces
        // rejects the namespace; in both cases proot is the working choice.
        let mut args = bwrap_mount_args(Path::new(STORE_ROOT), true);
        args.extend(["/bin/sh".to_string(), "-c".to_string(), "true".to_string()]);
        if can_bind_store && probe(&path, &args) {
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

fn probe<S: AsRef<std::ffi::OsStr>>(program: &Path, args: &[S]) -> bool {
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

/// The bwrap mount layout: the host root, plus a writable overlay over the
/// logical store. A per-path bind needs a writable mount point under
/// `/nix/store`, which is root-owned on a host with a system Nix; the overlay
/// creates that mount point in the sandbox's own tmpfs while the host store
/// stays visible as the lower layer.
fn bwrap_mount_args(store_root: &Path, overlay: bool) -> Vec<String> {
    let mut args = vec!["--dev-bind".to_string(), "/".to_string(), "/".to_string()];
    if overlay && store_root.is_dir() {
        let store = store_root.to_string_lossy().into_owned();
        args.extend(["--overlay-src".to_string(), store.clone()]);
        args.extend(["--tmp-overlay".to_string(), store]);
    }
    args
}

/// Build the command that runs `argv` with the private store bound in. bwrap
/// reports the pid of the program on `info_fd`; the others have no such option.
pub fn build_command(
    mechanism: &Mechanism,
    binds: &[Bind],
    argv: &[String],
    info_fd: Option<i32>,
) -> Result<Command> {
    let (program, rest) = argv
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("empty argv"))?;

    let mut command = match mechanism {
        Mechanism::Direct => Command::new(program),
        Mechanism::Bwrap(bwrap) => {
            let mut command = Command::new(bwrap);
            if let Some(fd) = info_fd {
                command.args(["--info-fd".to_string(), fd.to_string()]);
            }
            command.args(bwrap_mount_args(Path::new(STORE_ROOT), !binds.is_empty()));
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
        let command = build_command(&mechanism, &binds(), &argv(), None).unwrap();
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
    fn bwrap_overlay_brackets_the_store_when_it_exists() {
        let store = tempfile::tempdir().unwrap();
        let store_root = store.path().to_string_lossy().into_owned();
        assert_eq!(
            bwrap_mount_args(store.path(), true),
            vec![
                "--dev-bind",
                "/",
                "/",
                "--overlay-src",
                store_root.as_str(),
                "--tmp-overlay",
                store_root.as_str()
            ]
        );
    }

    #[test]
    fn bwrap_skips_the_overlay_without_a_system_store_or_binds() {
        let missing = Path::new("/nonexistent/cram-test-store");
        assert_eq!(
            bwrap_mount_args(missing, true),
            vec!["--dev-bind", "/", "/"]
        );

        let store = tempfile::tempdir().unwrap();
        assert_eq!(
            bwrap_mount_args(store.path(), false),
            vec!["--dev-bind", "/", "/"]
        );
    }

    #[test]
    fn proot_command_uses_colon_binds() {
        let mechanism = Mechanism::Proot(PathBuf::from("/usr/bin/proot"));
        let command = build_command(&mechanism, &binds(), &argv(), None).unwrap();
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
        assert!(build_command(&mechanism, &binds(), &argv(), None).is_err());
    }
}
