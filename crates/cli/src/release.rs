//! `cram release` and `cram promote`: publish a built artifact to a target and
//! move the `.well-known/cram` pointers that installed apps resolve.
//!
//! A [`Target`] is where releases go. `gitlab` is production: the artifact
//! goes to the project's generic package registry and the pointers are
//! committed to the website project that serves the update domain. `local-dir`
//! mirrors that layout into a directory, which `cram dev` (or `cram serve`)
//! serves, so the same release path can be exercised without any remote.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Exit code for "published, but no channel pointer moved".
pub const EXIT_NO_CHANNEL: i32 = 42;

/// Where the update pointers live below an update domain's web root.
pub const POINTER_ROOT: &str = ".well-known/cram";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum TargetKind {
    Gitlab,
    LocalDir,
}

impl TargetKind {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "gitlab" => Ok(Self::Gitlab),
            "local-dir" => Ok(Self::LocalDir),
            other => bail!("unknown release target `{other}` (expected `gitlab` or `local-dir`)"),
        }
    }
}

/// What a publish or promote did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The version and channel pointers now name this release.
    ChannelMoved,
    /// The artifact is published but no pointer was written (no update domain).
    NoChannel,
}

pub trait Target {
    /// Upload `artifact` as `app` `version`, then point `version` and `channel`
    /// at it.
    fn publish(&self, app: &str, version: &str, channel: &str, artifact: &Path) -> Result<Outcome>;
    /// Point `channel` (and `version`) at an already published release.
    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome>;
    /// Human-readable plan for `--dry-run`.
    fn describe(&self, app: &str, version: &str, channel: &str) -> Vec<String>;
}

/// Names that become path segments and URL parts. Anything that could escape
/// its directory or break a URL is refused.
pub fn check_name(what: &str, value: &str) -> Result<()> {
    let ok = !value.is_empty()
        && !value.starts_with('.')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
    if !ok {
        bail!("invalid {what} `{value}`: use letters, digits, `.`, `_`, `-`, `+`");
    }
    Ok(())
}

pub fn artifact_file_name(app: &str) -> String {
    format!("{app}-linux-amd64")
}

/// `<app>-v<semver>` tags carry the version after the last `-v`.
pub fn version_from_tag(tag: &str) -> Option<&str> {
    let (_, version) = tag.rsplit_once("-v")?;
    (!version.is_empty()).then_some(version)
}

// ---------------------------------------------------------------- local-dir

pub struct LocalDir {
    pub dir: PathBuf,
    pub url: Option<String>,
}

impl LocalDir {
    fn artifact_rel(app: &str, version: &str) -> String {
        format!("artifacts/{app}/{version}/{}", artifact_file_name(app))
    }

    fn pointer_path(&self, kind: &str, name: &str) -> PathBuf {
        self.dir.join(POINTER_ROOT).join(kind).join(name)
    }

    fn write_pointers(&self, app: &str, version: &str, channel: &str) -> Result<()> {
        let rel = Self::artifact_rel(app, version);
        let artifact = self.dir.join(&rel);
        for (kind, name) in [("versions", version), ("channels", channel)] {
            let path = self.pointer_path(kind, name);
            match &self.url {
                Some(url) => atomic_write(
                    &path,
                    format!("{}/{rel}", url.trim_end_matches('/')).as_bytes(),
                )?,
                None => atomic_link_or_copy(&artifact, &path)?,
            }
        }
        Ok(())
    }
}

impl LocalDir {
    /// `release.json` at the web root describes the latest release published
    /// here: enough for an installer script to pin the artifact and check its
    /// hash. `artifact` is relative to `artifacts/`.
    fn write_release_json(
        &self,
        app: &str,
        version: &str,
        channel: &str,
        artifact: &Path,
    ) -> Result<()> {
        use sha2::{Digest, Sha256};
        let mut file = std::fs::File::open(artifact)
            .with_context(|| format!("reading {}", artifact.display()))?;
        let mut hasher = Sha256::new();
        std::io::copy(&mut file, &mut hasher)?;
        let rel = Self::artifact_rel(app, version);
        let json = serde_json::json!({
            "app": app,
            "version": version,
            "channel": channel,
            "artifact": rel.strip_prefix("artifacts/").unwrap_or(&rel),
            "sha256": hex::encode(hasher.finalize()),
            "url": self.url.as_ref().map(|u| format!("{}/{rel}", u.trim_end_matches('/'))),
        });
        atomic_write(
            &self.dir.join("release.json"),
            &serde_json::to_vec_pretty(&json)?,
        )
    }
}

impl Target for LocalDir {
    fn publish(&self, app: &str, version: &str, channel: &str, artifact: &Path) -> Result<Outcome> {
        let dest = self.dir.join(Self::artifact_rel(app, version));
        atomic_copy(artifact, &dest)?;
        self.write_pointers(app, version, channel)?;
        self.write_release_json(app, version, channel, &dest)?;
        Ok(Outcome::ChannelMoved)
    }

    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        let artifact = self.dir.join(Self::artifact_rel(app, version));
        if !artifact.is_file() {
            bail!(
                "{app} {version} was not released to {} (missing {})",
                self.dir.display(),
                artifact.display()
            );
        }
        self.write_pointers(app, version, channel)?;
        Ok(Outcome::ChannelMoved)
    }

    fn describe(&self, app: &str, version: &str, channel: &str) -> Vec<String> {
        vec![
            format!("target: local-dir {}", self.dir.display()),
            format!(
                "artifact: {}",
                self.dir.join(Self::artifact_rel(app, version)).display()
            ),
            format!(
                "pointer: {}",
                self.pointer_path("versions", version).display()
            ),
            format!(
                "pointer: {}",
                self.pointer_path("channels", channel).display()
            ),
        ]
    }
}

/// Write via a sibling temporary file and rename, so a server (or a running
/// `update`) never reads a half-written file.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = prepare_tmp(path)?;
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("installing {}", path.display()))
}

fn atomic_copy(src: &Path, dest: &Path) -> Result<()> {
    let tmp = prepare_tmp(dest)?;
    std::fs::copy(src, &tmp)
        .with_context(|| format!("copying {} to {}", src.display(), tmp.display()))?;
    std::fs::rename(&tmp, dest).with_context(|| format!("installing {}", dest.display()))
}

/// Hard-link `src` at `dest` (a pointer file that *is* the artifact), falling
/// back to a copy across filesystems.
fn atomic_link_or_copy(src: &Path, dest: &Path) -> Result<()> {
    let tmp = prepare_tmp(dest)?;
    if std::fs::hard_link(src, &tmp).is_err() {
        std::fs::copy(src, &tmp)
            .with_context(|| format!("copying {} to {}", src.display(), tmp.display()))?;
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("installing {}", dest.display()))
}

fn prepare_tmp(path: &Path) -> Result<PathBuf> {
    let dir = path.parent().context("path has no parent directory")?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path
        .file_name()
        .context("path has no file name")?
        .to_string_lossy();
    Ok(dir.join(format!(".{name}.{}.tmp", std::process::id())))
}

// ------------------------------------------------------------------- gitlab

pub enum GitlabAuth {
    /// `CI_JOB_TOKEN`, sent as `JOB-TOKEN`.
    Job(String),
    /// `CRAM_GITLAB_TOKEN`, sent as `PRIVATE-TOKEN`.
    Private(String),
}

pub struct Website {
    /// Project path owning the update domain, e.g. `slopkit/pot-website`.
    pub project: String,
    pub token: String,
    /// Full clone URL, overriding the one derived from the server host.
    pub clone_url: Option<String>,
    pub branch: String,
}

pub struct Gitlab {
    pub api_url: String,
    pub project_id: String,
    pub server_host: String,
    pub auth: GitlabAuth,
    pub website: Option<Website>,
    pub website_optional: bool,
}

impl Gitlab {
    fn package_url(&self, app: &str, version: &str) -> String {
        format!(
            "{}/projects/{}/packages/generic/{app}/{version}/{}",
            self.api_url.trim_end_matches('/'),
            self.project_id,
            artifact_file_name(app)
        )
    }

    /// Run `curl` with the auth header passed on stdin, so the token never
    /// shows up in the process list.
    fn curl(&self, args: &[&str]) -> Result<()> {
        let header = match &self.auth {
            GitlabAuth::Job(token) => format!("JOB-TOKEN: {token}\n"),
            GitlabAuth::Private(token) => format!("PRIVATE-TOKEN: {token}\n"),
        };
        let secret = match &self.auth {
            GitlabAuth::Job(t) | GitlabAuth::Private(t) => t.as_str(),
        };
        let mut child = Command::new("curl")
            .args(["--fail", "--show-error", "--silent", "--header", "@-"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("running curl")?;
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().context("curl stdin")?;
            stdin.write_all(header.as_bytes())?;
        }
        let out = child.wait_with_output().context("waiting for curl")?;
        if !out.status.success() {
            bail!(
                "curl failed ({}): {}",
                out.status,
                redact(&String::from_utf8_lossy(&out.stderr), &[secret])
            );
        }
        Ok(())
    }

    fn upload(&self, app: &str, version: &str, artifact: &Path) -> Result<()> {
        let url = self.package_url(app, version);
        let file = artifact.to_string_lossy();
        eprintln!("cram: uploading {} to {url}", artifact.display());
        self.curl(&[
            "--retry",
            "5",
            "--retry-all-errors",
            "--upload-file",
            &file,
            &url,
        ])
    }

    fn require_published(&self, app: &str, version: &str) -> Result<()> {
        let url = self.package_url(app, version);
        self.curl(&["--output", "/dev/null", &url])
            .with_context(|| format!("{app} {version} is not in the package registry ({url})"))
    }

    fn move_pointers(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        let Some(website) = &self.website else {
            if self.website_optional {
                eprintln!("cram: no website project and website_optional is set; no channel pointers written");
                return Ok(Outcome::ChannelMoved);
            }
            return Ok(Outcome::NoChannel);
        };
        self.require_published(app, version)?;
        let url = self.package_url(app, version);

        let work = tempfile::tempdir().context("creating a scratch directory")?;
        let clone_url = website.clone_url.clone().unwrap_or_else(|| {
            format!(
                "https://oauth2:{}@{}/{}.git",
                website.token, self.server_host, website.project
            )
        });
        let secrets = [website.token.as_str()];
        let repo = work.path().join("website");
        git(
            work.path(),
            &[
                "clone",
                "--quiet",
                "--depth",
                "1",
                "--branch",
                &website.branch,
                &clone_url,
                "website",
            ],
            &secrets,
        )?;

        for (kind, name) in [("versions", version), ("channels", channel)] {
            let path = repo.join(POINTER_ROOT).join(kind).join(name);
            std::fs::create_dir_all(path.parent().expect("pointer path has a parent"))?;
            std::fs::write(&path, &url).with_context(|| format!("writing {}", path.display()))?;
        }
        git(&repo, &["add", "-A"], &secrets)?;
        if git_quiet_ok(&repo, &["diff", "--cached", "--quiet"]) {
            eprintln!("cram: pointers already name {app} {version}; nothing to commit");
            return Ok(Outcome::ChannelMoved);
        }
        let message = format!("{app} {version}: channels/{channel}");
        git(
            &repo,
            &[
                "-c",
                &format!("user.email=cram@{}", self.server_host),
                "-c",
                "user.name=cram release",
                "commit",
                "--quiet",
                "-m",
                &message,
            ],
            &secrets,
        )?;
        let refspec = format!("HEAD:{}", website.branch);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match git(&repo, &["push", "--quiet", "origin", &refspec], &secrets) {
                Ok(()) => break,
                // Another release may have pushed meanwhile: rebase and retry.
                Err(_) if attempt < 3 => {
                    git(
                        &repo,
                        &["pull", "--quiet", "--rebase", "origin", &website.branch],
                        &secrets,
                    )?;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(Outcome::ChannelMoved)
    }
}

impl Target for Gitlab {
    fn publish(&self, app: &str, version: &str, channel: &str, artifact: &Path) -> Result<Outcome> {
        self.upload(app, version, artifact)?;
        self.move_pointers(app, version, channel)
    }

    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        self.move_pointers(app, version, channel)
    }

    fn describe(&self, app: &str, version: &str, channel: &str) -> Vec<String> {
        let mut lines = vec![
            "target: gitlab".to_string(),
            format!("upload: {}", self.package_url(app, version)),
        ];
        match &self.website {
            Some(w) => lines.push(format!(
                "pointers: {}/{POINTER_ROOT}/{{versions/{version},channels/{channel}}} on {}",
                w.project, w.branch
            )),
            None => lines.push("pointers: none (no website project)".to_string()),
        }
        lines
    }
}

fn redact(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        out = out.replace(secret, "***");
    }
    out
}

fn git(dir: &Path, args: &[&str], secrets: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} failed ({}): {}",
            args.iter()
                .find(|a| !a.starts_with('-'))
                .copied()
                .unwrap_or(""),
            out.status,
            redact(&String::from_utf8_lossy(&out.stderr), secrets)
        );
    }
    Ok(())
}

fn git_quiet_ok(dir: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// The warning printed when a release is published but no pointer moved.
pub fn no_channel_warning(app: &str) -> String {
    format!(
        "\x1b[33;1mWARNING: {app} is published, but no update channel moved.\x1b[0m\n  \
         The website project is empty, so no .well-known/cram pointer was written and installed apps keep resolving the previous version.\n  \
         Fix: set `website` in cram.toml [project] (or CRAM_WEBSITE_PROJECT),\n  \
         or set `website_optional = true` if this app has no update domain.\n  \
         Do not write the pointer files by hand."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_reject_traversal_and_junk() {
        for ok in ["stable", "0.5.0", "0.5.0-dev.17", "1.0.0+build"] {
            check_name("x", ok).unwrap();
        }
        for bad in ["", ".hidden", "..", "a/b", "a b", "a\\b", "../x"] {
            assert!(check_name("x", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn version_from_tag_takes_the_last_v_segment() {
        assert_eq!(version_from_tag("pot-v0.5.0"), Some("0.5.0"));
        assert_eq!(version_from_tag("rig-runtime-v1.2.3"), Some("1.2.3"));
        assert_eq!(version_from_tag("0.1.0"), None);
        assert_eq!(version_from_tag("pot-v"), None);
    }

    #[test]
    fn package_url_matches_the_ci_layout() {
        let g = Gitlab {
            api_url: "https://gl.example/api/v4/".into(),
            project_id: "42".into(),
            server_host: "gl.example".into(),
            auth: GitlabAuth::Job("t".into()),
            website: None,
            website_optional: false,
        };
        assert_eq!(
            g.package_url("pot", "0.5.0"),
            "https://gl.example/api/v4/projects/42/packages/generic/pot/0.5.0/pot-linux-amd64"
        );
    }

    #[test]
    fn redact_hides_secrets() {
        assert_eq!(
            redact("fatal: https://oauth2:abc@h/p", &["abc"]),
            "fatal: https://oauth2:***@h/p"
        );
    }

    #[test]
    fn local_dir_without_url_links_the_artifact_into_pointers() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("built");
        std::fs::write(&artifact, b"ARTIFACT").unwrap();
        let target = LocalDir {
            dir: dir.path().join("root"),
            url: None,
        };
        target
            .publish("demo", "0.1.0-dev.1", "dev", &artifact)
            .unwrap();
        let root = dir.path().join("root");
        assert_eq!(
            std::fs::read(root.join(".well-known/cram/channels/dev")).unwrap(),
            b"ARTIFACT"
        );
        assert_eq!(
            std::fs::read(root.join(".well-known/cram/versions/0.1.0-dev.1")).unwrap(),
            b"ARTIFACT"
        );
        assert!(root
            .join("artifacts/demo/0.1.0-dev.1/demo-linux-amd64")
            .is_file());
        let release: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("release.json")).unwrap()).unwrap();
        assert_eq!(release["version"], "0.1.0-dev.1");
        assert_eq!(release["artifact"], "demo/0.1.0-dev.1/demo-linux-amd64");
        // sha256("ARTIFACT")
        assert_eq!(
            release["sha256"],
            "7fbd7ef36fdd97293aa5b3bcd597146101d3ea9a12b271ed0c88bdca25b63d12"
        );
    }

    #[test]
    fn local_dir_with_url_writes_pointers_and_promote_moves_a_channel() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("built");
        std::fs::write(&artifact, b"ARTIFACT").unwrap();
        let root = dir.path().join("root");
        let target = LocalDir {
            dir: root.clone(),
            url: Some("http://127.0.0.1:9/".into()),
        };
        target.publish("demo", "1.0.0", "beta", &artifact).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".well-known/cram/channels/beta")).unwrap(),
            "http://127.0.0.1:9/artifacts/demo/1.0.0/demo-linux-amd64"
        );
        target.promote("demo", "1.0.0", "stable").unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".well-known/cram/channels/stable")).unwrap(),
            "http://127.0.0.1:9/artifacts/demo/1.0.0/demo-linux-amd64"
        );
        assert!(target.promote("demo", "9.9.9", "stable").is_err());
    }
}
