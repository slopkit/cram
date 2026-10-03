//! devenv adapter: resolve a devenv project into the store path of its
//! environment, which `cram build` can pack.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct DevenvEnvironment {
    pub project: PathBuf,
    /// Store path of the realized devenv profile (`DEVENV_PROFILE`).
    pub profile: String,
    /// App environment from `devenv info`, minus devenv plumbing and
    /// build-host paths.
    pub env: BTreeMap<String, String>,
}

/// Resolve (and, if needed, realize) the environment for a devenv project.
pub fn resolve(project: &Path) -> Result<DevenvEnvironment> {
    if !project.join("devenv.nix").exists() && !project.join("devenv.yaml").exists() {
        bail!(
            "{} does not look like a devenv project (no devenv.nix/devenv.yaml)",
            project.display()
        );
    }

    let info = query_info(project)?;
    let profile =
        parse_profile(&info).context("could not find DEVENV_PROFILE in `devenv info` output")?;
    let env = parse_env(&info);
    if !Path::new(&profile).exists() {
        // `devenv info` reports a path that may not be realized yet.
        let status = Command::new("devenv")
            .args(["shell", "--", "true"])
            .current_dir(project)
            .status()
            .context("failed to run `devenv shell` to realize the environment")?;
        if !status.success() {
            bail!("`devenv shell` failed to realize the environment");
        }
    }
    if !Path::new(&profile).exists() {
        bail!("devenv profile {profile} was not created");
    }
    Ok(DevenvEnvironment {
        project: project.to_path_buf(),
        profile,
        env,
    })
}

fn query_info(project: &Path) -> Result<String> {
    let output = Command::new("devenv")
        .args(["info"])
        .current_dir(project)
        .output()
        .context("failed to run `devenv info`; is devenv installed?")?;
    if !output.status.success() {
        bail!(
            "`devenv info` failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Environment lines reported by `devenv info`, minus devenv plumbing and
/// build-host paths that must not leak into the packed app.
pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    const DENY: &[&str] = &["PATH", "PYTHONPATH", "NIX_PYTHONPATH", "dontAddPythonPath"];
    let mut env = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("- ") else {
            continue;
        };
        let Some((key, value)) = rest.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || key.starts_with("DEVENV_") || DENY.contains(&key) {
            continue;
        }
        env.insert(key.to_string(), value.trim().to_string());
    }
    env
}

/// Extract `DEVENV_PROFILE` from `devenv info` output.
pub fn parse_profile(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("- ")
            .and_then(|rest| rest.strip_prefix("DEVENV_PROFILE:"))
            .map(|v| v.trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_profile_from_info() {
        let sample = "\
Inputs:
├───nixpkgs: github:...
# env
- DEVENV_DOTFILE: /tmp/.devenv
- DEVENV_PROFILE: /nix/store/7ixk-devenv-profile
- DEVENV_ROOT: /tmp
";
        assert_eq!(
            parse_profile(sample),
            Some("/nix/store/7ixk-devenv-profile".to_string())
        );
    }

    #[test]
    fn parses_app_env_and_skips_devenv_plumbing() {
        let sample = "\
# env
- DEVENV_ROOT: /tmp/proj
- DEVENV_PROFILE: /nix/store/x-profile
- PATH: /tmp/proj/.devenv/profile/bin:/usr/bin
- REPORT_GREETING: hello from devenv
- PYTHONPATH: /nix/store/y-sitecustomize.py
";
        let env = parse_env(sample);
        assert_eq!(
            env.get("REPORT_GREETING").map(String::as_str),
            Some("hello from devenv")
        );
        assert!(!env.contains_key("DEVENV_ROOT"));
        assert!(!env.contains_key("PATH"));
        assert!(!env.contains_key("PYTHONPATH"));
    }

    #[test]
    fn missing_profile_is_none() {
        assert_eq!(parse_profile("# env\n- DEVENV_ROOT: /tmp\n"), None);
    }

    #[test]
    fn rejects_non_devenv_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(resolve(dir.path()).is_err());
    }
}
