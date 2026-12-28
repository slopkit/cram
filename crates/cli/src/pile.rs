//! The `pile` release target: file packages in Pile, SlopKit's code host.
//!
//! `/pkg/<org>/files/<app>/<version>/<file>` keeps a file for ever, a channel is
//! a tag on the package, and Pile itself answers installed copies below
//! `<app>/.well-known/cram`. So there are no pointer files to commit anywhere.

use crate::config::POINTER_ROOT;
use crate::release::{artifact_file_name, Outcome, Target};
use crate::signing;
use anyhow::{bail, Context, Result};
use cram_core::{artifact, http, settings::Ref};
use reqwest::blocking::{Body, Client, RequestBuilder, Response};
use reqwest::{StatusCode, Url};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long one request may take, the upload of a large app included.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Waits before the next try when the server cannot be reached or is starting.
const PAUSES: [u64; 4] = [1, 3, 10, 30];

pub enum Token {
    Value(String),
    /// Read again for every request, because whoever writes it may renew it.
    File(PathBuf),
}

impl Token {
    fn read(&self) -> Result<String> {
        match self {
            Self::Value(value) => Ok(value.clone()),
            Self::File(path) => Ok(std::fs::read_to_string(path)
                .with_context(|| format!("reading the token in {}", path.display()))?
                .trim()
                .to_string()),
        }
    }
}

pub struct Pile {
    client: Client,
    /// `<server>/pkg/<org>/files`.
    files: String,
    token: Token,
    /// The repository a new package belongs to. A Check does not need it.
    repo: Option<String>,
}

impl Pile {
    /// `in_check` is true inside of a Pile Check, whose token came from this
    /// very address.
    pub fn new(
        server: &str,
        org: &str,
        repo: Option<String>,
        token: Token,
        in_check: bool,
    ) -> Result<Self> {
        let server = server.trim_end_matches('/');
        let url =
            Url::parse(server).with_context(|| format!("PILE_URL `{server}` is no address"))?;
        let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
        match url.scheme() {
            "https" => {}
            "http" if here || in_check => {}
            _ => bail!("PILE_URL `{server}` must begin with https://, or anybody on the way can read the token"),
        }
        http::install_crypto_provider();
        let client = Client::builder()
            .user_agent("cram")
            .connect_timeout(Duration::from_secs(30))
            .timeout(REQUEST_TIMEOUT)
            // The token must not follow the server to another address.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the HTTP client")?;
        Ok(Self {
            client,
            files: format!("{server}/pkg/{org}/files"),
            token,
            repo,
        })
    }

    fn file_url(&self, app: &str, version: &str, file: &str) -> String {
        format!("{}/{app}/{version}/{file}", self.files)
    }

    fn tag_url(&self, app: &str, channel: &str) -> String {
        format!("{}/{app}/-/tags/{channel}", self.files)
    }

    /// Where copies built for this package look for updates.
    pub fn update_base(&self, app: &str) -> String {
        format!("{}/{app}/{POINTER_ROOT}", self.files)
    }

    /// Sends what `request` makes, again when the server was not there. Every
    /// request here may be repeated: the same bytes twice are one release.
    fn send(&self, what: &str, request: impl Fn() -> Result<RequestBuilder>) -> Result<Response> {
        let mut pauses = PAUSES.iter();
        loop {
            let sent = request()?.bearer_auth(self.token.read()?).send();
            let problem = match sent {
                Ok(answer) if answer.status().is_success() => return Ok(answer),
                Ok(answer) => {
                    let status = answer.status();
                    let text = format!("{what}: {}", said(status, answer));
                    if !status.is_server_error() && status != StatusCode::TOO_MANY_REQUESTS {
                        bail!(text);
                    }
                    text
                }
                Err(err) => format!("{what}: {:#}", anyhow::Error::new(err)),
            };
            let Some(pause) = pauses.next() else {
                bail!(problem);
            };
            eprintln!("cram: {problem}; trying again in {pause} s");
            std::thread::sleep(Duration::from_secs(*pause));
        }
    }

    fn upload(&self, app: &str, version: &str, name: &str, file: &Path) -> Result<()> {
        let mut url = Url::parse(&self.file_url(app, version, name))?;
        if let Some(repo) = &self.repo {
            url.query_pairs_mut().append_pair("repo", repo);
        }
        eprintln!("cram: uploading {} to {url}", file.display());
        let sum = sha256(file)?;
        self.send(&format!("uploading {name}"), || {
            let body =
                std::fs::File::open(file).with_context(|| format!("reading {}", file.display()))?;
            Ok(self
                .client
                .put(url.clone())
                .header("X-Checksum-Sha256", &sum)
                .body(Body::from(body)))
        })?;
        Ok(())
    }

    fn move_channel(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        let url = self.tag_url(app, channel);
        self.send(&format!("moving the channel {channel}"), || {
            Ok(self.client.put(&url).body(version.to_string()))
        })?;
        Ok(self.seen(app, version, channel))
    }

    /// Asks as an installed copy does: without a token. A package that is not
    /// public answers it like one that does not exist.
    fn seen(&self, app: &str, version: &str, channel: &str) -> Outcome {
        let url = Ref::Channel(channel.to_string()).url(&self.update_base(app));
        let wanted = self.file_url(app, version, &artifact_file_name(app));
        let same = |line: &[u8]| path_in_pile(line) == path_in_pile(wanted.as_bytes());
        let answer = http::NetHttpClient::new().and_then(|client| client.get(&url));
        match answer {
            Ok(line) if same(&line) => Outcome::ChannelMoved,
            Ok(line) => Outcome::Unseen(format!(
                "{url} names {} and not {wanted}",
                String::from_utf8_lossy(&line)
            )),
            Err(err) => Outcome::Unseen(format!("{err:#}")),
        }
    }
}

impl Target for Pile {
    fn publish(&self, app: &str, version: &str, channel: &str, artifact: &Path) -> Result<Outcome> {
        let file = artifact_file_name(app);
        let base = self.update_base(app);
        let asks = artifact::read_manifest_from_path(artifact)?
            .update
            .map(|update| update.base);
        let asks_here = |asks: &str| path_in_pile(asks.as_bytes()) == path_in_pile(base.as_bytes());
        if !asks.as_deref().is_some_and(asks_here) {
            eprintln!(
                "cram: note: this build looks for updates at {}, not at {base}. Set `update_url` in cram.toml when copies should move here",
                asks.as_deref().unwrap_or("no address")
            );
        }
        let signature = signing::signature_path(artifact);
        // First, so the artifact is never there without it.
        if signature.exists() {
            let name = format!("{file}{}", cram_core::sign::SUFFIX);
            self.upload(app, version, &name, &signature)?;
        }
        self.upload(app, version, &file, artifact)?;
        self.move_channel(app, version, channel)
    }

    fn promote(&self, app: &str, version: &str, channel: &str) -> Result<Outcome> {
        let url = self.file_url(app, version, &artifact_file_name(app));
        self.send(&format!("{app} {version} is not in Pile ({url})"), || {
            Ok(self.client.head(&url))
        })?;
        self.move_channel(app, version, channel)
    }

    fn describe(&self, app: &str, version: &str, channel: &str) -> Vec<String> {
        vec![
            "target: pile".to_string(),
            format!(
                "upload: {}",
                self.file_url(app, version, &artifact_file_name(app))
            ),
            format!("tag: {}", self.tag_url(app, channel)),
            format!("updates: {}", self.update_base(app)),
        ]
    }
}

/// The part of a package's address that is the same for everybody. A Machine may
/// know the server under another name than the public one.
fn path_in_pile(address: &[u8]) -> Option<&str> {
    let address = std::str::from_utf8(address).ok()?.trim();
    Some(&address[address.find("/pkg/")?..])
}

/// What the server says in words, or its status when it says nothing.
fn said(status: StatusCode, answer: Response) -> String {
    let message = answer
        .json::<serde_json::Value>()
        .ok()
        .and_then(|body| Some(body.get("message")?.as_str()?.to_string()));
    match message {
        Some(message) => format!("{message} (HTTP {})", status.as_u16()),
        None => format!("HTTP {status}"),
    }
}

fn sha256(file: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut from =
        std::fs::File::open(file).with_context(|| format!("reading {}", file.display()))?;
    std::io::copy(&mut from, &mut hasher)?;
    Ok(hex::encode(hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pile(server: &str, in_check: bool) -> Result<Pile> {
        Pile::new(server, "acme", None, Token::Value("t".into()), in_check)
    }

    #[test]
    fn addresses_are_those_pile_serves() {
        let p = pile("https://pile.example/", false).unwrap();
        assert_eq!(
            p.describe("pot", "0.5.0", "beta")[1..],
            [
                "upload: https://pile.example/pkg/acme/files/pot/0.5.0/pot-linux-amd64",
                "tag: https://pile.example/pkg/acme/files/pot/-/tags/beta",
                "updates: https://pile.example/pkg/acme/files/pot/.well-known/cram",
            ]
        );
    }

    #[test]
    fn a_token_is_not_sent_over_plain_http() {
        assert!(pile("http://pile.example", false).is_err());
        assert!(pile("ftp://pile.example", true).is_err());
        pile("http://127.0.0.1:7461", false).unwrap();
        // A Check already got its token from this address.
        pile("http://pile.lan", true).unwrap();
    }
}
