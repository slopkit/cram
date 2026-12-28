//! `cram release` and `cram promote`: publish a built artifact to a target and
//! move the `.well-known/cram` pointers that installed apps resolve.
//!
//! A [`Target`] is where releases go. `gitlab` is production: the artifact
//! goes to the project's generic package registry and the pointers are
//! committed to the website project that serves the update domain. `pile` (see
//! [`crate::pile`]) publishes to Pile, which answers installed copies itself.
//! A last release on `gitlab` can send copies there (see
//! [`Gitlab::check_move`]). `local-dir`
//! mirrors that layout into a directory, which `cram dev` (or `cram serve`)
//! serves, so the same release path can be exercised without any remote.

use crate::atomic;
use crate::build::{build_one, BuildArgs};
use crate::config::{self, CHANNELS, POINTER_ROOT, VERSIONS};
use crate::pile::{Pile, Token};
use crate::{manifest_base_dir, resolve_local_path, resolve_sign_path, signing};
use anyhow::{bail, Context, Result};
use clap::{Args, ValueEnum};
use cram_core::artifact;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Exit code for "published, but no channel pointer moved".
pub const EXIT_NO_CHANNEL: i32 = 42;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum TargetKind {
    Gitlab,
    Pile,
    LocalDir,
}

impl TargetKind {
    /// Parse a target named by `CRAM_RELEASE_TARGET` or `[release] target`.
    ///
    /// The accepted names come from the same `ValueEnum` derive clap uses for
    /// `--target`, so a new variant cannot be selectable from the flag but
    /// unknown to the environment and manifest paths.
    pub fn parse(value: &str) -> Result<Self> {
        Self::from_str(value, false).map_err(|_| {
            let names: Vec<String> = Self::value_variants()
                .iter()
                .filter_map(|kind| kind.to_possible_value())
                .map(|name| format!("`{}`", name.get_name()))
                .collect();
            anyhow::anyhow!(
                "unknown release target `{value}` (expected {})",
                names.join(", ")
            )
        })
    }
}

/// The pointer files one release writes: the version and the channel it moves.
fn pointer_files<'a>(version: &'a str, channel: &'a str) -> [(&'static str, &'a str); 2] {
    [(VERSIONS, version), (CHANNELS, channel)]
}

/// What a publish or promote did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The version and channel pointers now name this release.
    ChannelMoved,
    /// The artifact is published but no pointer was written (no update domain).
    NoChannel,
    /// The channel moved, but an installed copy does not get this release, for
    /// this reason.
    Unseen(String),
}

pub trait Target {
    /// Upload `artifact`, and its signature if it has one, as `app` `version`,
    /// then point `version` and `channel` at it.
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

/// One release's artifact, relative to a local-dir target's `artifacts/` root:
/// `<app>/<version>/<artifact file>`.
fn artifact_key(app: &str, version: &str) -> String {
    format!("{app}/{version}/{}", artifact_file_name(app))
}

/// The directory under a local-dir target's web root that holds every released
/// version of `app`.
pub fn versions_dir(app: &str) -> String {
    format!("artifacts/{app}")
}

/// One release's artifact, relative to a local-dir target's web root.
pub fn artifact_rel(app: &str, version: &str) -> String {
    format!(
        "{}/{version}/{}",
        versions_dir(app),
        artifact_file_name(app)
    )
}

/// The version a release tag carries: `<app>-v1.2.3` (after the last `-v`),
/// `v1.2.3`, or a bare `1.2.3`.
pub fn version_from_tag(tag: &str) -> Option<&str> {
    let starts_digit = |s: &str| s.starts_with(|c: char| c.is_ascii_digit());
    if let Some((_, version)) = tag.rsplit_once("-v") {
        return starts_digit(version).then_some(version);
    }
    let version = tag.strip_prefix('v').unwrap_or(tag);
    starts_digit(version).then_some(version)
}

// ---------------------------------------------------------------- local-dir

pub struct LocalDir {
    pub dir: PathBuf,
    pub url: Option<String>,
}

/// Put the signature of `from` next to `to`, a copy of it. An unsigned one must
/// not keep the signature of what was there before.
fn copy_signature(from: &Path, to: &Path) -> Result<()> {
    let signature = signing::signature_path(from);
    if signature.exists() {
        atomic::copy(&signature, &signing::signature_path(to))
    } else {
        signing::remove_signature(to)
    }
}

impl LocalDir {
    fn pointer_path(&self, kind: &str, name: &str) -> PathBuf {
        self.dir.join(POINTER_ROOT).join(kind).join(name)
    }

    fn write_pointers(&self, app: &str, version: &str, channel: &str) -> Result<()> {
        let rel = artifact_rel(app, version);
        let artifact = self.dir.join(&rel);
        for (kind, name) in pointer_files(version, channel) {
            let path = self.pointer_path(kind, name);
            match &self.url {
                Some(url) => atomic::write(
                    &path,
                    format!("{}/{rel}", url.trim_end_matches('/')).as_bytes(),
                )?,
                None => {
                    atomic::link_or_copy(&artifact, &path)?;
                    copy_signature(&artifact, &path)?;
                }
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
        let rel = artifact_rel(app, version);
        let json = serde_json::json!({
            "app": app,
            "version": version,
            "channel": channel,
            "artifact": artifact_key(app, version),
            "sha256": hex::encode(hasher.finalize()),
            "url": self.url.as_ref().map(|u| format!("{}/{rel}", u.trim_end_matches('/'))),
        });
        atomic::write(
            &self.dir.join("release.json"),
            &serde_json::to_vec_pretty(&json)?,
        )
    }
}

impl Target for LocalDir {
    fn publish(&self, app: &str, version: &str, channel: &str, artifact: &Path) -> Result<Outcome> {
        let dest = self.dir.join(artifact_rel(app, version));
        atomic::copy(artifact, &dest)?;
        copy_signature(artifact, &dest)?;
        self.write_pointers(app, version, channel)?;
        self.write_release_json(app, version, channel, &dest)?;
        Ok(Outcome::ChannelMoved)
    }

    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        let artifact = self.dir.join(artifact_rel(app, version));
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
                self.dir.join(artifact_rel(app, version)).display()
            ),
            format!(
                "pointer: {}",
                self.pointer_path(VERSIONS, version).display()
            ),
            format!(
                "pointer: {}",
                self.pointer_path(CHANNELS, channel).display()
            ),
        ]
    }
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
    /// Web root inside the website project, relative; `.` for the repo root.
    pub root: String,
}

pub struct Gitlab {
    pub api_url: String,
    pub project_id: String,
    pub server_host: String,
    pub auth: GitlabAuth,
    pub website: Option<Website>,
    pub website_optional: bool,
    /// The address below `domain`, when cram.toml sends copies elsewhere with
    /// `update_url`. `None` while nothing moves.
    pub moves_from: Option<String>,
}

impl Gitlab {
    /// A release whose copies will ask another address: the last one here. That
    /// address has to have this very file, and a release on the channel, which
    /// may be a later one. Otherwise every copy that updates is cut off, and
    /// nothing published here can reach it again.
    fn check_move(&self, channel: &str, artifact: &Path) -> Result<()> {
        use cram_core::settings::Ref;
        let Some(from) = &self.moves_from else {
            return Ok(());
        };
        let manifest = artifact::read_manifest_from_path(artifact)?;
        // An older release still asks here: going back to it moves nobody.
        let Some(update) = manifest.update.filter(|update| update.base != *from) else {
            return Ok(());
        };
        let (app, version, base) = (&manifest.name, &manifest.version, &update.base);
        let there = |reference: Ref| {
            cram_core::update::offered(base, &reference, app, &update.trusted_keys).with_context(
                || {
                    format!(
                        "{app} {version} sends installed copies to {base}, and they would get \
                         no update there. Release this file there first"
                    )
                },
            )
        };
        if there(Ref::Version(version.clone()))? != std::fs::read(artifact)? {
            bail!("{base} has another file as {app} {version}. Release this one there first");
        }
        there(Ref::Channel(channel.to_string()))?;
        eprintln!("cram: installed copies move to {base} with {app} {version}");
        Ok(())
    }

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

    fn upload(&self, file: &Path, url: &str) -> Result<()> {
        eprintln!("cram: uploading {} to {url}", file.display());
        let file = file.to_string_lossy();
        self.curl(&[
            "--retry",
            "5",
            "--retry-all-errors",
            "--upload-file",
            &file,
            url,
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
        let (clone_url, auth) = match &website.clone_url {
            Some(url) => (url.clone(), Vec::new()),
            None => {
                let url = format!("https://{}/{}.git", self.server_host, website.project);
                let auth = git_auth(&self.server_host, &url, &website.token);
                (url, auth)
            }
        };
        let git = |dir: &Path, args: &[&str]| git(dir, args, &auth, &[website.token.as_str()]);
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
        )?;

        for (kind, name) in pointer_files(version, channel) {
            let path = repo
                .join(&website.root)
                .join(POINTER_ROOT)
                .join(kind)
                .join(name);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, &url).with_context(|| format!("writing {}", path.display()))?;
        }
        git(&repo, &["add", "-A"])?;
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
        )?;
        let refspec = format!("HEAD:{}", website.branch);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match git(&repo, &["push", "--quiet", "origin", &refspec]) {
                Ok(()) => break,
                // Another release may have pushed meanwhile: rebase and retry.
                Err(_) if attempt < 3 => {
                    git(
                        &repo,
                        &["pull", "--quiet", "--rebase", "origin", &website.branch],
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
        self.check_move(channel, artifact)?;
        let url = self.package_url(app, version);
        let signature = signing::signature_path(artifact);
        // First, so the artifact is never there without it.
        if signature.exists() {
            self.upload(&signature, &format!("{url}{}", cram_core::sign::SUFFIX))?;
        }
        self.upload(artifact, &url)?;
        self.move_pointers(app, version, channel)
    }

    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        if self.moves_from.is_some() {
            let scratch = tempfile::tempdir().context("creating a scratch directory")?;
            let file = scratch.path().join(artifact_file_name(app));
            let url = self.package_url(app, version);
            self.curl(&["--output", &file.to_string_lossy(), &url])
                .with_context(|| {
                    format!("{app} {version} is not in the package registry ({url})")
                })?;
            self.check_move(channel, &file)?;
        }
        self.move_pointers(app, version, channel)
    }

    fn describe(&self, app: &str, version: &str, channel: &str) -> Vec<String> {
        let mut lines = vec![
            "target: gitlab".to_string(),
            format!("upload: {}", self.package_url(app, version)),
        ];
        match &self.website {
            Some(w) => lines.push(format!(
                "pointers: {}/{}{POINTER_ROOT}/{{{VERSIONS}/{version},{CHANNELS}/{channel}}} on {}",
                w.project,
                root_prefix(&w.root),
                w.branch
            )),
            None => lines.push("pointers: none (no website project)".to_string()),
        }
        if let Some(from) = &self.moves_from {
            lines.push(format!("moves: installed copies leave {from}"));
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

/// Environment that lets git reach `url` on `host` with `token`. git asks a
/// credential helper, and the helper reads the token from the environment: in
/// a URL it would show in the process list and stay in the clone's config.
///
/// The empty helper drops the ones configured for the host (a CI job token),
/// and mapping the URL to itself keeps rewrite rules out, because git takes the
/// longest match.
fn git_auth(host: &str, url: &str, token: &str) -> Vec<(String, String)> {
    const HELPER: &str = r#"!f() { test "$1" = get || exit 0; echo username=oauth2; echo "password=$CRAM_GIT_TOKEN"; }; f"#;
    let first = std::env::var("GIT_CONFIG_COUNT")
        .ok()
        .and_then(|count| count.parse::<usize>().ok())
        .unwrap_or(0);
    let helper = format!("credential.https://{host}.helper");
    let config = [
        (helper.clone(), String::new()),
        (helper, HELPER.to_string()),
        (format!("url.{url}.insteadOf"), url.to_string()),
    ];
    let mut env = vec![
        ("CRAM_GIT_TOKEN".to_string(), token.to_string()),
        (
            "GIT_CONFIG_COUNT".to_string(),
            (first + config.len()).to_string(),
        ),
    ];
    for (i, (key, value)) in config.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{}", first + i), key));
        env.push((format!("GIT_CONFIG_VALUE_{}", first + i), value));
    }
    env
}

fn git(dir: &Path, args: &[&str], auth: &[(String, String)], secrets: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .envs(auth.iter().map(|(key, value)| (key, value)))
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

/// The warning printed when installed copies do not get what was released.
fn unseen_warning(app: &str, why: &str) -> String {
    format!(
        "\x1b[33;1mWARNING: {app} is published, but installed copies do not get it.\x1b[0m\n  \
         {why}\n  \
         They ask without a token, so the package has to be public: an admin sets that in Pile.\n  \
         Set `website_optional = true` in cram.toml [project] if nobody should update from here."
    )
}

// ------------------------------------------------------------------ commands

#[derive(Args)]
pub(crate) struct ReleaseArgs {
    #[arg(long, default_value = "cram.toml")]
    config: PathBuf,
    /// App name in cram.toml.
    #[arg(long)]
    app: String,
    /// Version to release. Defaults to the version in `CI_COMMIT_TAG`
    /// (`<app>-v<version>`, `v<version>` or `<version>`), then the artifact's, then cram.toml's.
    #[arg(long)]
    version: Option<String>,
    /// Channel to move. Defaults to the app's first channel.
    #[arg(long)]
    channel: Option<String>,
    /// Release target: `gitlab` (default), `pile` or `local-dir`. Also
    /// `CRAM_RELEASE_TARGET` or `[release] target`.
    #[arg(long, value_enum)]
    target: Option<TargetKind>,
    /// `local-dir`: directory that mirrors an update domain's web root. Also
    /// `CRAM_RELEASE_DIR` or `[release] dir`.
    #[arg(long)]
    dir: Option<PathBuf>,
    /// Release this prebuilt artifact instead of building one.
    #[arg(long)]
    artifact: Option<PathBuf>,
    /// Where to keep the built artifact (default: a scratch directory).
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Signing key, as in `cram build --sign`; overrides `[project] sign_key`.
    #[arg(long)]
    sign: Option<PathBuf>,
    #[arg(long)]
    runtime: Option<PathBuf>,
    #[arg(long)]
    bwrap: Option<PathBuf>,
    #[arg(long)]
    proot: Option<PathBuf>,
    /// Print what would be published and exit; builds and uploads nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
pub(crate) struct PromoteArgs {
    #[arg(long, default_value = "cram.toml")]
    config: PathBuf,
    #[arg(long)]
    app: String,
    /// An already released version.
    #[arg(long)]
    version: String,
    /// Channel to move. Defaults to the app's first channel.
    #[arg(long)]
    channel: Option<String>,
    #[arg(long, value_enum)]
    target: Option<TargetKind>,
    #[arg(long)]
    dir: Option<PathBuf>,
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Pick and configure the release target: flag, then environment, then
/// `cram.toml`, then `gitlab`.
fn resolve_target(
    cfg: &config::Config,
    app: &config::App,
    kind: Option<TargetKind>,
    dir: Option<&Path>,
    base_dir: &Path,
) -> Result<Box<dyn Target>> {
    use {Gitlab, GitlabAuth, LocalDir, TargetKind, Website};
    let kind = match kind {
        Some(kind) => kind,
        None => match env_nonempty("CRAM_RELEASE_TARGET").or_else(|| cfg.release.target.clone()) {
            Some(name) => TargetKind::parse(&name)?,
            None => TargetKind::Gitlab,
        },
    };
    match kind {
        TargetKind::LocalDir => {
            let dir = dir
                .map(Path::to_path_buf)
                .or_else(|| env_nonempty("CRAM_RELEASE_DIR").map(PathBuf::from))
                .or_else(|| {
                    cfg.release
                        .dir
                        .as_deref()
                        .map(|d| resolve_local_path(d, base_dir))
                })
                .context("the local-dir target needs --dir, CRAM_RELEASE_DIR or [release] dir")?;
            let url = env_nonempty("CRAM_RELEASE_URL").or_else(|| cfg.release.url.clone());
            Ok(Box::new(LocalDir { dir, url }))
        }
        TargetKind::Gitlab => {
            let need = |name: &str| {
                env_nonempty(name).with_context(|| {
                    format!("the gitlab target needs ${name} (it is set in GitLab CI)")
                })
            };
            let (api_url, project_id, server_host) = (
                need("CI_API_V4_URL")?,
                need("CI_PROJECT_ID")?,
                need("CI_SERVER_HOST")?,
            );
            let auth = match (
                env_nonempty("CI_JOB_TOKEN"),
                env_nonempty("CRAM_GITLAB_TOKEN"),
            ) {
                (Some(token), _) => GitlabAuth::Job(token),
                (None, Some(token)) => GitlabAuth::Private(token),
                (None, None) => {
                    bail!("the gitlab target needs $CI_JOB_TOKEN or $CRAM_GITLAB_TOKEN")
                }
            };
            let project =
                env_nonempty("CRAM_WEBSITE_PROJECT").or_else(|| cfg.project.website.clone());
            let website = match project {
                None => None,
                Some(project) => {
                    let token = match cfg.project.website_token.as_deref() {
                        Some(var) => env_nonempty(var).with_context(|| {
                            format!("website_token names ${var}, but it is not set")
                        })?,
                        None => env_nonempty("CRAM_WEBSITE_TOKEN").with_context(|| {
                            format!("writing pointers to {project} needs $CRAM_WEBSITE_TOKEN")
                        })?,
                    };
                    Some(Website {
                        project,
                        token,
                        clone_url: env_nonempty("CRAM_WEBSITE_URL"),
                        branch: env_nonempty("CRAM_WEBSITE_BRANCH")
                            .unwrap_or_else(|| "main".to_string()),
                        root: website_root(
                            env_nonempty("CRAM_WEBSITE_ROOT")
                                .or_else(|| cfg.project.website_root.clone()),
                        )?,
                    })
                }
            };
            Ok(Box::new(Gitlab {
                api_url,
                project_id,
                server_host,
                auth,
                website,
                website_optional: website_optional(cfg),
                moves_from: app.update_url.as_ref().and(app.domain_base()),
            }))
        }
        TargetKind::Pile => {
            let need = |name: &str| {
                env_nonempty(name).with_context(|| {
                    format!("the pile target needs ${name} (it is set in a Pile Check)")
                })
            };
            let (server, org) = (need("PILE_URL")?, need("PILE_ORG")?);
            check_name("PILE_ORG", &org)?;
            let token = match (env_nonempty("PILE_TOKEN"), env_nonempty("PILE_TOKEN_FILE")) {
                (Some(token), _) => Token::Value(token),
                (None, Some(file)) => Token::File(file.into()),
                (None, None) => bail!("the pile target needs $PILE_TOKEN or $PILE_TOKEN_FILE"),
            };
            let in_check = env_nonempty("PILE_RUN").is_some();
            let repo = env_nonempty("PILE_REPO");
            Ok(Box::new(Pile::new(&server, &org, repo, token, in_check)?))
        }
    }
}

/// Nobody updates this app, so a release that no copy sees is no warning.
fn website_optional(cfg: &config::Config) -> bool {
    match env_nonempty("CRAM_WEBSITE_OPTIONAL") {
        Some(value) => value == "true",
        None => cfg.project.website_optional.unwrap_or(false),
    }
}

/// Validates `website_root`: a relative path inside the website project.
fn website_root(root: Option<String>) -> Result<String> {
    let root = root.unwrap_or_else(|| ".".to_string());
    let path = Path::new(&root);
    if path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        bail!("website_root `{root}` must be a relative path inside the website project");
    }
    Ok(root)
}

/// `root` as a path prefix for messages: empty for the repo root.
fn root_prefix(root: &str) -> String {
    match root.trim_end_matches('/') {
        "" | "." => String::new(),
        root => format!("{root}/"),
    }
}

fn finish(outcome: Outcome, app: &str, cfg: &config::Config) {
    let warning = match outcome {
        Outcome::ChannelMoved => return,
        Outcome::NoChannel => no_channel_warning(app),
        Outcome::Unseen(_) if website_optional(cfg) => return,
        Outcome::Unseen(why) => unseen_warning(app, &why),
    };
    eprintln!("{warning}");
    std::process::exit(EXIT_NO_CHANNEL);
}

/// Installed apps check updates against the keys they know. A release they
/// would refuse must fail here.
fn check_signature(
    cfg: &config::Config,
    artifact: &Path,
    manifest: &cram_core::manifest::Manifest,
) -> Result<()> {
    let mut keys = cfg.project.trusted_keys.clone();
    if let Some(update) = &manifest.update {
        keys.extend(update.trusted_keys.iter().cloned());
    }
    if keys.is_empty() {
        return Ok(());
    }
    let signature = std::fs::read_to_string(signing::signature_path(artifact))
        .context("it is unsigned, but apps expect a signature: pass --sign or set sign_key")?;
    cram_core::sign::verify(&keys, &std::fs::read(artifact)?, &signature)
}

pub(crate) fn release_cmd(args: ReleaseArgs) -> Result<()> {
    let cfg = config::load(&args.config)?;
    let base_dir = manifest_base_dir(&args.config);
    let app = config::find_app(&cfg, &args.app, &args.config)?;

    let artifact_manifest = args
        .artifact
        .as_deref()
        .map(artifact::read_manifest_from_path)
        .transpose()?;
    let version = args
        .version
        .clone()
        .or_else(|| {
            env_nonempty("CI_COMMIT_TAG")
                .as_deref()
                .and_then(version_from_tag)
                .map(str::to_string)
        })
        .or_else(|| artifact_manifest.as_ref().map(|m| m.version.clone()))
        .unwrap_or_else(|| app.version.clone());
    let channel = args
        .channel
        .clone()
        .unwrap_or_else(|| app.release_channel().to_string());
    check_name("app name", &app.name)?;
    check_name("version", &version)?;
    check_name("channel", &channel)?;

    let target = resolve_target(&cfg, app, args.target, args.dir.as_deref(), &base_dir)?;
    if args.dry_run {
        eprintln!(
            "cram: would release {} {version} to channel {channel}",
            app.name
        );
        for line in target.describe(&app.name, &version, &channel) {
            eprintln!("  {line}");
        }
        return Ok(());
    }

    let scratch;
    let artifact_path = match &args.artifact {
        Some(path) => path.clone(),
        None => {
            let path = match &args.output {
                Some(path) => path.clone(),
                None => {
                    scratch = tempfile::tempdir().context("creating a scratch directory")?;
                    scratch.path().join(artifact_file_name(&app.name))
                }
            };
            let sign = match &args.sign {
                Some(path) => Some(path.clone()),
                None => cfg
                    .project
                    .sign_key
                    .as_deref()
                    .map(resolve_sign_path)
                    .transpose()?,
            };
            let build_args = BuildArgs {
                config: Some(args.config.clone()),
                app: Some(app.name.clone()),
                output: path.clone(),
                runtime: args.runtime.clone(),
                bwrap: args.bwrap.clone(),
                proot: args.proot.clone(),
                gc_max_age_days: 30,
                ..Default::default()
            };
            build_one(
                &build_args,
                Some(app),
                sign.as_deref(),
                &cfg.project.trusted_keys,
                Some(&base_dir),
                Some(&version),
            )?;
            path
        }
    };

    let built = artifact::read_manifest_from_path(&artifact_path)?;
    if built.name != app.name || built.version != version {
        bail!(
            "{} is {} {}, but the release is {} {version}",
            artifact_path.display(),
            built.name,
            built.version,
            app.name
        );
    }
    check_signature(&cfg, &artifact_path, &built)
        .with_context(|| format!("{} cannot be released", artifact_path.display()))?;
    let outcome = target.publish(&app.name, &version, &channel, &artifact_path)?;
    eprintln!("cram: released {} {version} (channel {channel})", app.name);
    finish(outcome, &app.name, &cfg);
    Ok(())
}

pub(crate) fn promote_cmd(args: PromoteArgs) -> Result<()> {
    let cfg = config::load(&args.config)?;
    let base_dir = manifest_base_dir(&args.config);
    let app = config::find_app(&cfg, &args.app, &args.config)?;
    let channel = args
        .channel
        .clone()
        .unwrap_or_else(|| app.release_channel().to_string());
    check_name("version", &args.version)?;
    check_name("channel", &channel)?;
    let target = resolve_target(&cfg, app, args.target, args.dir.as_deref(), &base_dir)?;
    let outcome = target.promote(&app.name, &args.version, &channel)?;
    eprintln!(
        "cram: {} {} is now on channel {channel}",
        app.name, args.version
    );
    finish(outcome, &app.name, &cfg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_finds_the_token_without_it_being_in_the_url() {
        use std::io::Write;
        let url = "https://gl.example/site/web.git";
        let auth = git_auth("gl.example", url, "websecret");
        assert!(auth
            .iter()
            .all(|(key, value)| key == "CRAM_GIT_TOKEN" || !value.contains("websecret")));

        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            cmd.args([
                "-c",
                "credential.https://gl.example.helper=!echo password=job; :",
            ])
            .args([
                "-c",
                "url.https://ci:job@gl.example/.insteadOf=https://gl.example/",
            ])
            .args(args)
            .envs(auth.iter().map(|(key, value)| (key, value)))
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
            cmd.spawn().unwrap()
        };
        // Its own rewrite rules and helpers for the host lose.
        let out = git(&["ls-remote", "--get-url", url])
            .wait_with_output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), url);

        let mut fill = git(&["credential", "fill"]);
        fill.stdin
            .take()
            .unwrap()
            .write_all(b"protocol=https\nhost=gl.example\n\n")
            .unwrap();
        let out = fill.wait_with_output().unwrap();
        let answer = String::from_utf8_lossy(&out.stdout);
        assert!(answer.contains("username=oauth2\n"), "{answer}");
        assert!(answer.contains("password=websecret\n"), "{answer}");
    }

    #[test]
    fn every_name_the_target_flag_accepts_parses_from_the_environment_path() {
        for kind in TargetKind::value_variants() {
            let name = kind
                .to_possible_value()
                .expect("every target kind has a name")
                .get_name()
                .to_string();
            assert_eq!(TargetKind::parse(&name).unwrap(), *kind, "{name}");
        }

        let err = TargetKind::parse("ftp").unwrap_err().to_string();
        assert!(
            err.contains("unknown release target `ftp` (expected `gitlab`, `pile`, `local-dir`)"),
            "{err}"
        );
    }

    #[test]
    fn a_release_writes_the_version_and_channel_pointers() {
        assert_eq!(
            pointer_files("1.2.3", "beta"),
            [(VERSIONS, "1.2.3"), (CHANNELS, "beta")]
        );
    }

    #[test]
    fn website_root_defaults_to_the_repo_root_and_stays_inside_it() {
        assert_eq!(website_root(None).unwrap(), ".");
        assert_eq!(website_root(Some("public".into())).unwrap(), "public");
        for bad in ["/srv/www", "../other", "public/../../x"] {
            assert!(website_root(Some(bad.into())).is_err(), "{bad}");
        }
        assert_eq!(root_prefix("."), "");
        assert_eq!(root_prefix("public/"), "public/");
    }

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
        assert_eq!(version_from_tag("0.1.0"), Some("0.1.0"));
        assert_eq!(version_from_tag("v0.1.0"), Some("0.1.0"));
        assert_eq!(version_from_tag("0.1.0-rc.1"), Some("0.1.0-rc.1"));
        assert_eq!(version_from_tag("pot-v"), None);
        assert_eq!(version_from_tag("nightly"), None);
        assert_eq!(version_from_tag("v"), None);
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
            moves_from: None,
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
