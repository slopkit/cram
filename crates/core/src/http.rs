//! Minimal HTTP/1.1 client used by the updater: plain `http://` and `https://`
//! over rustls, with a compiled-in webpki root store.

use anyhow::{anyhow, bail, Context, Result};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;

/// The rest of the runtime fetches through this trait so tests can substitute a
/// fake without a network.
pub trait HttpClient {
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

/// Maximum number of `3xx` redirects followed before giving up.
const MAX_REDIRECTS: usize = 10;

/// A real HTTP client: plain sockets for `http://`, rustls for `https://`.
pub struct NetHttpClient {
    config: Arc<rustls::ClientConfig>,
}

impl NetHttpClient {
    pub fn new() -> Result<Self> {
        Ok(Self {
            config: Arc::new(build_config()),
        })
    }
}

impl Default for NetHttpClient {
    fn default() -> Self {
        Self {
            config: Arc::new(build_config()),
        }
    }
}

fn build_config() -> rustls::ClientConfig {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

impl HttpClient for NetHttpClient {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let mut current = url.to_string();
        for redirects in 0..=MAX_REDIRECTS {
            let (status, location, body) = self.get_once(&current)?;
            if (300..400).contains(&status) {
                if redirects == MAX_REDIRECTS {
                    bail!("too many redirects fetching {url}");
                }
                let location = location.with_context(|| {
                    format!("redirect {status} from {current} had no Location header")
                })?;
                current = resolve_location(&current, &location)?;
                continue;
            }
            if !(200..300).contains(&status) {
                bail!("GET {current} failed: HTTP {status}");
            }
            return Ok(body);
        }
        unreachable!("redirect loop always returns or bails")
    }
}

impl NetHttpClient {
    fn get_once(&self, url: &str) -> Result<(u16, Option<String>, Vec<u8>)> {
        let parsed = parse_url(url)?;
        let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port))
            .with_context(|| format!("connecting to {}:{}", parsed.host, parsed.port))?;

        let raw = if parsed.tls {
            let server_name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
                .map_err(|_| anyhow!("invalid TLS server name `{}`", parsed.host))?;
            let conn = rustls::ClientConnection::new(self.config.clone(), server_name)
                .with_context(|| format!("starting TLS session with {}", parsed.host))?;
            let mut stream = rustls::StreamOwned::new(conn, tcp);
            exchange(&mut stream, &parsed)?
        } else {
            let mut stream = tcp;
            exchange(&mut stream, &parsed)?
        };

        match raw.windows(4).position(|w| w == b"\r\n\r\n") {
            Some(i) => response_body(&raw[..i], &raw[i + 4..], url),
            None => response_body(&raw, &[], url),
        }
    }
}

fn exchange<S: Read + Write>(stream: &mut S, url: &Url) -> Result<Vec<u8>> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: cram\r\nConnection: close\r\n\r\n",
        url.path, url.authority
    );
    stream
        .write_all(request.as_bytes())
        .context("sending HTTP request")?;
    stream.flush().context("flushing HTTP request")?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .context("reading HTTP response")?;
    Ok(raw)
}

fn resolve_location(base: &str, location: &str) -> Result<String> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(location.to_string());
    }
    let parsed = parse_url(base)?;
    if location.starts_with('/') {
        return Ok(format!(
            "{}://{}{}",
            parsed.scheme, parsed.authority, location
        ));
    }
    let dir = match parsed.path.rfind('/') {
        Some(i) => &parsed.path[..=i],
        None => "/",
    };
    Ok(format!(
        "{}://{}{}{}",
        parsed.scheme, parsed.authority, dir, location
    ))
}

struct Url {
    scheme: String,
    authority: String,
    host: String,
    port: u16,
    path: String,
    tls: bool,
}

fn parse_url(url: &str) -> Result<Url> {
    let (scheme, rest) = url
        .split_once("://")
        .with_context(|| format!("invalid URL `{url}`"))?;
    let tls = match scheme {
        "https" => true,
        "http" => false,
        other => bail!("unsupported URL scheme `{other}` in `{url}`"),
    };

    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        bail!("URL `{url}` has no host");
    }

    let (host, port) = split_host_port(authority, tls)?;
    Ok(Url {
        scheme: scheme.to_string(),
        authority: authority.to_string(),
        host,
        port,
        path,
        tls,
    })
}

fn split_host_port(authority: &str, tls: bool) -> Result<(String, u16)> {
    let default_port = if tls { 443 } else { 80 };
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .with_context(|| format!("malformed IPv6 host `{authority}`"))?;
        let port = match after.strip_prefix(':') {
            Some(port) => port
                .parse()
                .with_context(|| format!("invalid port in `{authority}`"))?,
            None if after.is_empty() => default_port,
            None => bail!("malformed host `{authority}`"),
        };
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) => {
            let port = port
                .parse()
                .with_context(|| format!("invalid port in `{authority}`"))?;
            Ok((host.to_string(), port))
        }
        None => Ok((authority.to_string(), default_port)),
    }
}

/// Parse a response head plus already-split body into `(status, Location, body)`.
pub fn response_body(
    head: &[u8],
    rest: &[u8],
    url: &str,
) -> Result<(u16, Option<String>, Vec<u8>)> {
    let text = String::from_utf8_lossy(head);
    let mut lines = text.split("\r\n").filter(|line| !line.is_empty());

    let status_line = lines
        .next()
        .with_context(|| format!("empty response from {url}"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .with_context(|| format!("malformed status line `{status_line}` from {url}"))?
        .parse::<u16>()
        .with_context(|| format!("malformed status code in `{status_line}` from {url}"))?;

    let mut location = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("location") {
                location = Some(value.trim().to_string());
            }
        }
    }

    Ok((status, location, rest.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_location_and_body() {
        let raw = b"HTTP/1.1 302 Found\r\nLocation: https://x/y\r\nContent-Length: 0\r\n\r\n";
        let (status, loc, body) = response_body(raw, b"", "https://x").unwrap();
        assert_eq!(status, 302);
        assert_eq!(loc.as_deref(), Some("https://x/y"));
        assert!(body.is_empty());

        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
        let (status, _loc, body) =
            response_body(&raw[..raw.len() - 2], b"hi", "https://x").unwrap();
        assert_eq!((status, body.as_slice()), (200, b"hi".as_slice()));
    }

    #[test]
    fn plain_http_get_round_trips() {
        use std::io::BufRead;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                request.push_str(&line);
            }
            assert!(request.starts_with("GET /hello HTTP/1.1\r\n"), "{request}");
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                .unwrap();
        });

        let client = NetHttpClient::new().unwrap();
        let body = client
            .get(&format!("http://127.0.0.1:{port}/hello"))
            .unwrap();
        assert_eq!(body, b"hello");
        server.join().unwrap();
    }
}
