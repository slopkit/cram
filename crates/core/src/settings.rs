//! Per-install update reference settings.
//!
//! An installed app records which update `Ref` it tracks in
//! `$HOME/<app>/cram.json`. The `CRAM_CHANNEL` and `CRAM_VERSION` environment
//! variables override the file at load time (version wins over channel).
//! `CRAM_UPDATE_URL` likewise overrides the update base baked into the
//! manifest, so a build can be exercised against a local release target
//! without changing its bytes.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The update reference an install tracks: a channel name or a pinned version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    Channel(String),
    Version(String),
}

impl Ref {
    /// The URL segment below an update base, e.g. `<base>/channels/stable` or
    /// `<base>/versions/1.2.3`.
    pub fn url(&self, base: &str) -> String {
        match self {
            Ref::Channel(name) => format!("{base}/channels/{name}"),
            Ref::Version(version) => format!("{base}/versions/{version}"),
        }
    }
}

/// Install-time settings persisted as JSON.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

impl Settings {
    /// The reference this install updates from: a pinned version wins, then a
    /// channel, then the `stable` channel.
    pub fn reference(&self) -> Ref {
        if let Some(version) = &self.version {
            Ref::Version(version.clone())
        } else if let Some(channel) = &self.channel {
            Ref::Channel(channel.clone())
        } else {
            Ref::Channel("stable".to_string())
        }
    }
}

/// The settings file for `app` under an explicit `home` directory.
pub fn path_with(home: &Path, app: &str) -> PathBuf {
    home.join(app).join("cram.json")
}

/// The settings file for `app` under `$HOME`.
pub fn path(app: &str) -> Result<PathBuf> {
    Ok(path_with(&home_dir()?, app))
}

/// Load settings for `app` from `$HOME`, applying environment overrides.
pub fn load(app: &str) -> Result<Settings> {
    load_from(&home_dir()?, app)
}

/// Load settings for `app` from an explicit `home` directory, applying the
/// `CRAM_CHANNEL` and `CRAM_VERSION` environment overrides. A missing file
/// yields `Settings::default()`.
///
/// An environment override replaces the whole ref: applying `CRAM_CHANNEL`
/// clears any file-pinned `version`, and vice versa, so `reference()` cannot
/// let the file win over the environment.
pub fn load_from(home: &Path, app: &str) -> Result<Settings> {
    let file = path_with(home, app);
    let mut settings = if file.exists() {
        let bytes = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", file.display()))?
    } else {
        Settings::default()
    };

    if let Ok(channel) = std::env::var("CRAM_CHANNEL") {
        if !channel.is_empty() {
            settings.channel = Some(channel);
            settings.version = None;
        }
    }
    if let Ok(version) = std::env::var("CRAM_VERSION") {
        if !version.is_empty() {
            settings.version = Some(version);
            settings.channel = None;
        }
    }

    Ok(settings)
}

/// The update base from `CRAM_UPDATE_URL`, if set and non-empty. It replaces
/// the manifest's `update.base`; signature pinning still applies, so an
/// override can redirect where updates come from but not whom they must be
/// signed by.
pub fn update_base_override() -> Option<String> {
    std::env::var("CRAM_UPDATE_URL")
        .ok()
        .map(|url| url.trim().trim_end_matches('/').to_string())
        .filter(|url| !url.is_empty())
}

/// Save settings for `app` to `$HOME`.
pub fn save(app: &str, s: &Settings) -> Result<()> {
    save_to(&home_dir()?, app, s)
}

/// Save settings for `app` under an explicit `home` directory, creating the
/// install directory if needed.
pub fn save_to(home: &Path, app: &str, s: &Settings) -> Result<()> {
    let file = path_with(home, app);
    let dir = file
        .parent()
        .context("settings path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let json = serde_json::to_vec_pretty(s)?;
    std::fs::write(&file, json).with_context(|| format!("writing {}", file.display()))?;
    Ok(())
}

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_prefers_version_then_channel_then_stable() {
        let s = Settings {
            channel: None,
            version: Some("1.2.3".into()),
        };
        assert_eq!(s.reference(), Ref::Version("1.2.3".into()));
        let s = Settings {
            channel: Some("beta".into()),
            version: None,
        };
        assert_eq!(s.reference(), Ref::Channel("beta".into()));
        assert_eq!(
            Settings::default().reference(),
            Ref::Channel("stable".into())
        );
    }

    #[test]
    fn url_segments() {
        assert_eq!(
            Ref::Channel("stable".into()).url("https://x/.well-known/cram"),
            "https://x/.well-known/cram/channels/stable"
        );
        assert_eq!(
            Ref::Version("1.2.3".into()).url("https://x/.well-known/cram"),
            "https://x/.well-known/cram/versions/1.2.3"
        );
    }

    #[test]
    fn roundtrip_and_env_override() {
        let home = tempfile::tempdir().unwrap();
        let saved = Settings {
            channel: Some("beta".into()),
            version: None,
        };
        save_to(home.path(), "demo", &saved).unwrap();
        std::env::set_var("CRAM_CHANNEL", "nightly");
        assert_eq!(
            load_from(home.path(), "demo").unwrap().channel.as_deref(),
            Some("nightly")
        );
        std::env::remove_var("CRAM_CHANNEL");
        assert_eq!(
            load_from(home.path(), "demo").unwrap().channel.as_deref(),
            Some("beta")
        );
    }

    #[test]
    fn path_with_builds_install_path() {
        let home = Path::new("/home/u");
        assert_eq!(path_with(home, "demo"), Path::new("/home/u/demo/cram.json"));
    }
}
