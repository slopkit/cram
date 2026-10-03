//! `cram.toml` build manifest: what to package and how to publish it.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub project: Project,
    #[serde(rename = "app", default)]
    pub apps: Vec<App>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Project {
    pub sign_key: Option<String>,
    pub website: Option<String>,
    pub website_token: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct App {
    pub name: String,
    pub version: String,
    pub domain: String,
    pub channels: Vec<String>,
    #[serde(default)]
    pub devenv: Option<String>,
    #[serde(default)]
    pub flake: Option<String>,
    pub bin: String,
    #[serde(default)]
    pub process_manager: Option<Vec<String>>,
    #[serde(default)]
    pub gc_max_age_days: Option<u64>,
}

impl App {
    pub fn update_base(&self) -> String {
        format!(
            "https://{}/.well-known/cram",
            self.domain.trim_end_matches('/')
        )
    }
    pub fn release_channel(&self) -> &str {
        &self.channels[0]
    }
}

pub fn load(path: &Path) -> Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let cfg: Config =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    if cfg.apps.is_empty() {
        bail!("{}: no [[app]] entries", path.display());
    }
    for app in &cfg.apps {
        app.validate()?;
    }
    Ok(cfg)
}

impl App {
    fn validate(&self) -> Result<()> {
        let mut errors = Vec::new();
        if self.channels.is_empty() || !self.channels.iter().any(|c| c == "stable") {
            errors.push(format!(
                "app `{}`: channels must contain \"stable\"",
                self.name
            ));
        }
        match (&self.devenv, &self.flake) {
            (Some(_), None) | (None, Some(_)) => {}
            _ => errors.push(format!(
                "app `{}`: exactly one of `devenv` or `flake` is required",
                self.name
            )),
        }
        if errors.is_empty() {
            Ok(())
        } else {
            bail!("{}", errors.join("; "));
        }
    }
}

/// Rewrite `version = "<old>"` for the named `[[app]]` in place.
pub fn write_version(path: &Path, app: &str, new_version: &str) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let cfg: Config = toml::from_str(&text)?;
    let target = cfg
        .apps
        .iter()
        .find(|a| a.name == app)
        .with_context(|| format!("no app named `{app}`"))?;
    let old = format!("version = \"{}\"", target.version);
    if !text.contains(&old) {
        bail!("could not locate `{old}` to rewrite");
    }
    let new = format!("version = \"{new_version}\"");
    // Replace only the first occurrence after the app's `name` line.
    let name_line = format!("name = \"{app}\"");
    let start = text.find(&name_line).context("app name line not found")?;
    let (head, tail) = text.split_at(start);
    let tail = tail.replacen(&old, &new, 1);
    std::fs::write(path, format!("{head}{tail}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[project]
sign_key = "CRAM_SIGN_KEY"
website = "slopkit/rig-website"

[[app]]
name = "rig-runtime"
version = "1.2.3"
domain = "rig-runtime.slopkit.dev"
channels = ["stable", "beta"]
devenv = "."
bin = "bin/rig-runtime"
"#;

    #[test]
    fn parses_and_derives_base() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(&p, SAMPLE).unwrap();
        let cfg = load(&p).unwrap();
        assert_eq!(cfg.apps.len(), 1);
        assert_eq!(
            cfg.apps[0].update_base(),
            "https://rig-runtime.slopkit.dev/.well-known/cram"
        );
        assert_eq!(cfg.apps[0].release_channel(), "stable");
    }

    #[test]
    fn rejects_missing_stable_and_mutual_exclusion() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(
            &p,
            r#"
[[app]]
name = "x"
version = "1"
domain = "x.example"
channels = ["beta"]
devenv = "."
flake = "nixpkgs#x"
bin = "bin/x"
"#,
        )
        .unwrap();
        let err = load(&p).unwrap_err().to_string();
        assert!(err.contains("stable"), "{err}");
        assert!(err.contains("devenv"), "{err}");
    }
}
