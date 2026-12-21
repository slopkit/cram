//! HTTP client used by the updater: reqwest (blocking) on rustls with the ring
//! provider, trusting the platform verifier (the OS trust store).

use anyhow::{bail, Context, Result};
use std::fmt;
use std::io::Read;
use std::time::Duration;

/// Maximum number of `3xx` redirects followed before giving up.
const MAX_REDIRECTS: usize = 10;

/// Bound on TCP connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Bound on waiting for the response head and on each body read, so a hung
/// server cannot block forever.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

/// Install rustls' ring provider as the process default unless one is already
/// set. reqwest is built with `rustls-no-provider` and panics without one, so
/// every binary calls this at start; [`NetHttpClient`] calls it as well.
pub fn install_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Losing a race to another thread's install is fine: one is in place.
        // rustls 0.23.48 deprecates ring's provider (no post-quantum key exchange); SlopKit stays on ring by choice.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

/// A real HTTP client for `http://` and `https://` URLs.
pub struct NetHttpClient {
    client: reqwest::blocking::Client,
    /// When set, every request and every followed redirect must use `https`.
    /// Callers derive this from the scheme of the embedded update base so an
    /// `https` base cannot be downgraded to plain `http`.
    require_https: bool,
}

impl NetHttpClient {
    pub fn new() -> Result<Self> {
        Self::with_https_required(false)
    }

    /// Build a client. When `require_https` is set, the initial URL and every
    /// redirect target must be `https`; a plain-`http` target is refused before
    /// any connection to it is made.
    pub fn with_https_required(require_https: bool) -> Result<Self> {
        install_crypto_provider();
        let client = reqwest::blocking::Client::builder()
            .user_agent("cram")
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(IO_TIMEOUT)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                let original = attempt.previous().first().map(|url| url.as_str());
                match check_redirect(
                    original.unwrap_or_else(|| attempt.url().as_str()),
                    attempt.url().as_str(),
                    attempt.previous().len(),
                    require_https,
                ) {
                    Ok(()) => attempt.follow(),
                    Err(refused) => attempt.error(refused),
                }
            }))
            .build()
            .context(
                "building the HTTP client (it trusts the system CA store: install \
                 ca-certificates or set SSL_CERT_FILE)",
            )?;
        Ok(Self {
            client,
            require_https,
        })
    }
}

/// Why a redirect was not followed. Its text is the error `get` reports.
#[derive(Debug)]
struct RedirectRefused(String);

impl fmt::Display for RedirectRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RedirectRefused {}

/// Decide whether to follow a redirect to `target`. `previous` counts the URLs
/// already requested (the initial URL plus every redirect so far), so the
/// first redirect sees 1.
fn check_redirect(
    original: &str,
    target: &str,
    previous: usize,
    require_https: bool,
) -> Result<(), RedirectRefused> {
    if previous > MAX_REDIRECTS {
        return Err(RedirectRefused(format!(
            "too many redirects fetching {original}"
        )));
    }
    enforce_scheme(target, require_https).map_err(|err| RedirectRefused(err.to_string()))
}

/// Enforce the scheme floor before a request is sent; the redirect policy
/// applies it to every redirect target too.
fn enforce_scheme(url: &str, require_https: bool) -> Result<()> {
    if require_https && !is_https(url) {
        bail!("refusing to fetch {url} over plain http: the update base is https");
    }
    Ok(())
}

pub(crate) fn is_https(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

pub(crate) fn is_http(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
        || is_https(url)
}

impl NetHttpClient {
    /// Fetch `url`, following up to [`MAX_REDIRECTS`] redirects and enforcing
    /// the scheme floor on the URL and on every redirect target.
    pub fn get(&self, url: &str) -> Result<Vec<u8>> {
        enforce_scheme(url, self.require_https)?;
        let mut response = match self.client.get(url).send() {
            Ok(response) => response,
            Err(err) => {
                if let Some(refused) = find_refusal(&err) {
                    bail!("{refused}");
                }
                return Err(anyhow::Error::new(err).context(format!("GET {url}")));
            }
        };

        let status = response.status().as_u16();
        let current = response.url().to_string();
        if (300..400).contains(&status) {
            // reqwest hands back a redirect it could not follow.
            if response.headers().get(reqwest::header::LOCATION).is_none() {
                bail!("redirect {status} from {current} had no Location header");
            }
            bail!("redirect {status} from {current} has an invalid Location header");
        }
        if !(200..300).contains(&status) {
            bail!("GET {current} failed: HTTP {status}");
        }

        // `Read` applies the timeout to each read rather than to the whole
        // body, so a large artifact on a slow link still downloads.
        let mut body = Vec::new();
        response
            .read_to_end(&mut body)
            .with_context(|| format!("reading HTTP response from {current}"))?;
        Ok(body)
    }
}

fn find_refusal(err: &reqwest::Error) -> Option<&RedirectRefused> {
    let mut source = std::error::Error::source(err);
    while let Some(error) = source {
        if let Some(refused) = error.downcast_ref::<RedirectRefused>() {
            return Some(refused);
        }
        source = error.source();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::net::TcpListener;

    /// Serve `responses` to consecutive connections on a local port and return
    /// the base URL plus the request lines the server saw.
    fn serve(responses: Vec<Vec<u8>>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for response in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                    request.push_str(&line);
                }
                seen.push(request);
                sock.write_all(&response).unwrap();
            }
            seen
        });
        (format!("http://127.0.0.1:{port}"), server)
    }

    fn redirect_to(location: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn plain_http_get_round_trips() {
        let (base, server) = serve(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec(),
        ]);
        let body = NetHttpClient::new()
            .unwrap()
            .get(&format!("{base}/hello"))
            .unwrap();
        assert_eq!(body, b"hello");
        let seen = server.join().unwrap();
        assert!(
            seen[0].starts_with("GET /hello HTTP/1.1\r\n"),
            "{}",
            seen[0]
        );
        assert!(
            seen[0]
                .to_ascii_lowercase()
                .contains("user-agent: cram\r\n"),
            "{}",
            seen[0]
        );
    }

    #[test]
    fn chunked_http_get_round_trips() {
        let (base, server) = serve(vec![b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_vec()]);
        let body = NetHttpClient::new()
            .unwrap()
            .get(&format!("{base}/chunked"))
            .unwrap();
        assert_eq!(body, b"hello world");
        server.join().unwrap();
    }

    #[test]
    fn follows_relative_redirects() {
        let (base, server) = serve(vec![
            redirect_to("/a/b"),
            redirect_to("c"),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec(),
        ]);
        let body = NetHttpClient::new()
            .unwrap()
            .get(&format!("{base}/start"))
            .unwrap();
        assert_eq!(body, b"ok");
        let seen = server.join().unwrap();
        assert!(seen[1].starts_with("GET /a/b "), "{}", seen[1]);
        assert!(seen[2].starts_with("GET /a/c "), "{}", seen[2]);
    }

    #[test]
    fn follows_ten_redirects_and_refuses_the_eleventh() {
        let mut ten = vec![redirect_to("/next"); MAX_REDIRECTS];
        ten.push(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_vec());
        let (base, server) = serve(ten);
        let body = NetHttpClient::new()
            .unwrap()
            .get(&format!("{base}/start"))
            .unwrap();
        assert_eq!(body, b"ok");
        server.join().unwrap();

        let (base, server) = serve(vec![redirect_to("/next"); MAX_REDIRECTS + 1]);
        let url = format!("{base}/start");
        let err = NetHttpClient::new().unwrap().get(&url).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("too many redirects fetching {url}")
        );
        assert_eq!(server.join().unwrap().len(), MAX_REDIRECTS + 1);
    }

    #[test]
    fn redirect_without_location_is_an_error() {
        let (base, server) = serve(vec![
            b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ]);
        let url = format!("{base}/start");
        let err = NetHttpClient::new().unwrap().get(&url).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("redirect 302 from {url} had no Location header")
        );
        server.join().unwrap();
    }

    #[test]
    fn non_success_status_is_an_error() {
        let (base, server) = serve(vec![
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        ]);
        let url = format!("{base}/missing");
        let err = NetHttpClient::new().unwrap().get(&url).unwrap_err();
        assert_eq!(err.to_string(), format!("GET {url} failed: HTTP 404"));
        server.join().unwrap();
    }

    #[test]
    fn https_requirement_refuses_plain_http() {
        // The scheme floor is checked before connecting, so this is
        // deterministic even though the port is not listening.
        let client = NetHttpClient::with_https_required(true).unwrap();
        let err = client.get("http://127.0.0.1:9/plain").unwrap_err();
        assert!(err.to_string().contains("https"), "{err}");

        // Without the floor, plain http is still allowed.
        assert!(enforce_scheme("http://127.0.0.1:9/plain", false).is_ok());
    }

    #[test]
    fn https_requirement_refuses_downgrade_redirect() {
        let err = check_redirect("https://x/a", "http://down.example/z", 1, true).unwrap_err();
        assert_eq!(
            err.to_string(),
            "refusing to fetch http://down.example/z over plain http: the update base is https"
        );
        assert!(check_redirect("https://x/a", "https://up.example/z", 1, true).is_ok());
        assert!(check_redirect("http://x/a", "http://down.example/z", 1, false).is_ok());
    }

    #[test]
    fn redirect_limit_counts_previous_requests() {
        assert!(check_redirect("http://x/", "http://x/n", MAX_REDIRECTS, false).is_ok());
        let err = check_redirect("http://x/", "http://x/n", MAX_REDIRECTS + 1, false).unwrap_err();
        assert_eq!(err.to_string(), "too many redirects fetching http://x/");
    }

    /// One real HTTPS request: proves the ring provider and the platform
    /// verifier work. Needs the network and a system CA bundle, so it is
    /// opt-in: `CRAM_NET_TESTS=1 cargo test -p cram-core https_request`.
    #[test]
    fn https_request_uses_platform_verifier() {
        if std::env::var_os("CRAM_NET_TESTS").is_none() {
            return;
        }
        let body = NetHttpClient::with_https_required(true)
            .unwrap()
            .get("https://analytics.slopkit.dev/health")
            .unwrap();
        assert!(!body.is_empty());
    }
}
