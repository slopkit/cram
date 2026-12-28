//! `cram.toml` build manifest: what to package and how to publish it.

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub project: Project,
    #[serde(default)]
    pub release: Release,
    #[serde(rename = "app", default)]
    pub apps: Vec<App>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Project {
    pub sign_key: Option<String>,
    /// SSH public keys an update may be signed with besides the one that signs
    /// this release. List the next key here before signing with it.
    #[serde(default)]
    pub trusted_keys: Vec<String>,
    pub website: Option<String>,
    pub website_token: Option<String>,
    /// `true` when the app deliberately has no update domain, so a release
    /// that writes no channel pointer is not a warning.
    pub website_optional: Option<bool>,
    /// Directory of the website project that is served as the update domain's
    /// web root, e.g. `public` for an Astro site. Pointers are committed below
    /// `<website_root>/.well-known/cram`; the URL they resolve at is unchanged.
    pub website_root: Option<String>,
}

/// Where `cram release` publishes. Every key can be overridden by the
/// environment (`CRAM_RELEASE_TARGET`, `CRAM_RELEASE_DIR`, `CRAM_RELEASE_URL`).
#[derive(Debug, Default, Deserialize)]
pub struct Release {
    /// `gitlab` (the default), `pile` or `local-dir`.
    pub target: Option<String>,
    /// `local-dir`: the directory that mirrors an update domain's web root.
    pub dir: Option<String>,
    /// `local-dir`: base URL the directory is served at. With it, channel and
    /// version files are URL pointers like production; without it they hold
    /// the artifact itself.
    pub url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct App {
    pub name: String,
    pub version: String,
    /// Host of the update address, when it is a website of its own.
    pub domain: Option<String>,
    /// The whole update address, when it is not on `domain`: a package in Pile
    /// answers at `<server>/pkg/<org>/files/<app>/.well-known/cram`. Set beside
    /// `domain`, it is where installed copies go with the next release.
    pub update_url: Option<String>,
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
    /// Other files that carry this app's version: paths or globs relative to
    /// the directory holding cram.toml. `cram bump` rewrites them with
    /// cram.toml; `cram version check` verifies them.
    #[serde(default)]
    pub version_files: Vec<String>,
    /// Run `bin` in place, without bwrap/proot. Only for a static executable
    /// that needs nothing at `/nix/store`; `cram build` refuses anything else.
    #[serde(default)]
    pub relocatable: bool,
}

/// Where the update pointers live below an update domain's web root. The
/// runtime resolves `<base>/channels/<name>` and `<base>/versions/<version>`
/// beneath it, so `App::update_base` and the release targets must agree.
pub const POINTER_ROOT: &str = ".well-known/cram";

/// The two pointer files a release writes below [`POINTER_ROOT`]: the version
/// it published and the channel it moved.
pub const CHANNELS: &str = "channels";
pub const VERSIONS: &str = "versions";

impl App {
    /// The address a build looks for updates at.
    pub fn update_base(&self) -> String {
        match &self.update_url {
            Some(url) => url.trim_end_matches('/').to_string(),
            None => self.domain_base().unwrap_or_default(),
        }
    }

    /// The address below `domain`, which copies built before `update_url` was
    /// set still ask.
    pub fn domain_base(&self) -> Option<String> {
        let domain = self.domain.as_deref()?.trim_end_matches('/');
        Some(format!("https://{domain}/{POINTER_ROOT}"))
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
    let mut seen = HashSet::new();
    for app in &cfg.apps {
        if !seen.insert(app.name.as_str()) {
            bail!("app `{}`: duplicate app name", app.name);
        }
        app.validate()?;
    }
    Ok(cfg)
}

/// The `[[app]]` named `name` in a loaded manifest. Every command that takes an
/// app name resolves it here, so a missing app reads the same everywhere and
/// names the manifest it was looked up in.
pub fn find_app<'a>(cfg: &'a Config, name: &str, path: &Path) -> Result<&'a App> {
    cfg.apps
        .iter()
        .find(|app| app.name == name)
        .with_context(|| format!("no app named `{name}` in {}", path.display()))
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
        match (&self.domain, &self.update_url) {
            (None, None) => errors.push(format!(
                "app `{}`: set `domain` or `update_url`, where installed copies look for updates",
                self.name
            )),
            (_, Some(url)) if !cram_core::http::is_http(url) => errors.push(format!(
                "app `{}`: update_url `{url}` must begin with https://",
                self.name
            )),
            _ => {}
        }
        if self.version_files.iter().any(|f| f.trim().is_empty()) {
            errors.push(format!("app `{}`: empty `version_files` entry", self.name));
        }
        if errors.is_empty() {
            Ok(())
        } else {
            bail!("{}", errors.join("; "));
        }
    }
}

/// Rewrite the `version` value for the named `[[app]]` in place, preserving
/// the document's formatting. Errors if no `[[app]]` is named `app`.
#[cfg(test)]
pub fn write_version(path: &Path, app: &str, new_version: &str) -> Result<()> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let updated = rewrite_version(&text, path, app, new_version)?;
    std::fs::write(path, updated)?;
    Ok(())
}

/// `text` (the contents of `path`) with the named `[[app]]`'s `version` set to
/// `new_version`.
pub fn rewrite_version(text: &str, path: &Path, app: &str, new_version: &str) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .with_context(|| format!("parsing {}", path.display()))?;
    let apps = doc
        .get_mut("app")
        .and_then(|item| item.as_array_of_tables_mut())
        .with_context(|| format!("{}: no [[app]] entries", path.display()))?;
    let table = apps
        .iter_mut()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(app))
        .with_context(|| format!("no app named `{app}`"))?;
    if table.get("version").and_then(|v| v.as_str()).is_none() {
        bail!("app `{app}`: missing `version`");
    }
    table["version"] = toml_edit::value(new_version);
    if table.get("version").and_then(|v| v.as_str()) != Some(new_version) {
        bail!("failed to update `version` for app `{app}`");
    }
    Ok(doc.to_string())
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
    fn update_url_replaces_the_domain_and_one_of_them_is_needed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        let new = "https://pile.example/pkg/acme/files/rig-runtime/.well-known/cram";
        let domain = "domain = \"rig-runtime.slopkit.dev\"";

        let both = SAMPLE.replace(domain, &format!("{domain}\nupdate_url = \"{new}/\""));
        std::fs::write(&p, both).unwrap();
        let app = &load(&p).unwrap().apps[0];
        assert_eq!(app.update_base(), new);
        assert_eq!(
            app.domain_base().unwrap(),
            "https://rig-runtime.slopkit.dev/.well-known/cram"
        );

        std::fs::write(
            &p,
            SAMPLE.replace(domain, &format!("update_url = \"{new}\"")),
        )
        .unwrap();
        let app = &load(&p).unwrap().apps[0];
        assert_eq!(app.update_base(), new);
        assert_eq!(app.domain_base(), None);

        for (line, why) in [
            ("", "domain"),
            ("update_url = \"pile.example\"", "https://"),
        ] {
            std::fs::write(&p, SAMPLE.replace(domain, line)).unwrap();
            let err = load(&p).unwrap_err().to_string();
            assert!(err.contains(why), "{err}");
        }
    }

    #[test]
    fn rejects_duplicate_app_names() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(
            &p,
            r#"
[[app]]
name = "dup"
version = "1.0.0"
domain = "a.example"
channels = ["stable"]
devenv = "."
bin = "bin/a"

[[app]]
name = "dup"
version = "2.0.0"
domain = "b.example"
channels = ["stable"]
devenv = "."
bin = "bin/b"
"#,
        )
        .unwrap();
        let err = load(&p).unwrap_err().to_string();
        assert!(err.contains("app `dup`: duplicate app name"), "{err}");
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

    const TWO_APPS: &str = r#"
[[app]]
name = "a"
version = "1.0.0"
domain = "a.example"
channels = ["stable"]
devenv = "."
bin = "bin/a"

[[app]]
name = "b"
version = "1.0.0"
domain = "b.example"
channels = ["stable"]
devenv = "."
bin = "bin/b"
"#;

    #[test]
    fn write_version_bumps_only_named_app() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(&p, TWO_APPS).unwrap();
        write_version(&p, "b", "2.0.0").unwrap();
        let cfg = load(&p).unwrap();
        assert_eq!(cfg.apps[0].version, "1.0.0");
        assert_eq!(cfg.apps[1].version, "2.0.0");
    }

    #[test]
    fn write_version_handles_version_before_name() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(
            &p,
            r#"
[[app]]
version = "0.1.0"
name = "x"
domain = "x.example"
channels = ["stable"]
devenv = "."
bin = "bin/x"
"#,
        )
        .unwrap();
        write_version(&p, "x", "0.2.0").unwrap();
        let cfg = load(&p).unwrap();
        assert_eq!(cfg.apps[0].version, "0.2.0");
    }

    #[test]
    fn write_version_errors_on_unknown_app() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("cram.toml");
        std::fs::write(&p, TWO_APPS).unwrap();
        let err = write_version(&p, "nope", "9.9.9").unwrap_err().to_string();
        assert!(err.contains("nope"), "{err}");
    }
}
