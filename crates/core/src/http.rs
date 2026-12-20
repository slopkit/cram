//! Minimal HTTP/1.1 client used by the updater: plain `http://` and `https://`
//! over rustls, with a compiled-in webpki root store.

use anyhow::{anyhow, bail, Context, Result};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// Maximum number of `3xx` redirects followed before giving up.
const MAX_REDIRECTS: usize = 10;

/// Bound on TCP connect; DNS resolution happens before this.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Bound on each socket read/write so a hung server cannot block forever.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

/// A real HTTP client: plain sockets for `http://`, rustls for `https://`.
pub struct NetHttpClient {
    config: Arc<rustls::ClientConfig>,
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
    /// any connection is made.
    pub fn with_https_required(require_https: bool) -> Result<Self> {
        Ok(Self {
            config: Arc::new(build_config()?),
            require_https,
        })
    }
}

/// Enforce the scheme floor before a request is sent. A redirect is followed by
/// re-entering the loop, so this also guards every redirect target.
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

/// The provider is named rather than taken from rustls' crate features: in a
/// workspace build the CLI's telemetry client also enables `aws-lc-rs`, and
/// with two providers enabled rustls cannot pick a process default.
fn build_config() -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("rustls protocol versions")?
    .with_root_certificates(roots)
    .with_no_client_auth())
}

impl NetHttpClient {
    /// Fetch `url`, following up to [`MAX_REDIRECTS`] redirects and enforcing
    /// the scheme floor on the URL and on every redirect target.
    pub fn get(&self, url: &str) -> Result<Vec<u8>> {
        let mut current = url.to_string();
        for redirects in 0..=MAX_REDIRECTS {
            enforce_scheme(&current, self.require_https)?;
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
        let addrs = (parsed.host.as_str(), parsed.port)
            .to_socket_addrs()
            .with_context(|| format!("resolving {}:{}", parsed.host, parsed.port))?;

        // Try every resolved address (e.g. both A and AAAA) before giving up;
        // an unreachable IPv6 address must not mask a reachable IPv4 one.
        let mut last_error = None;
        let mut connected = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
        let tcp = match connected {
            Some(stream) => stream,
            None => {
                let reason = last_error
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "no addresses resolved".to_string());
                bail!("connecting to {}:{}: {reason}", parsed.host, parsed.port);
            }
        };
        tcp.set_read_timeout(Some(IO_TIMEOUT))
            .context("setting read timeout")?;
        tcp.set_write_timeout(Some(IO_TIMEOUT))
            .context("setting write timeout")?;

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
    if let Some(rest) = location.strip_prefix("//") {
        return Ok(format!("{}://{rest}", parsed.scheme));
    }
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
    let mut content_length = None;
    let mut transfer_encoding = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let value = value.trim();
            if name.eq_ignore_ascii_case("location") {
                location = Some(value.to_string());
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = Some(
                    value
                        .parse::<usize>()
                        .with_context(|| format!("invalid Content-Length `{value}` from {url}"))?,
                );
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                transfer_encoding = Some(value.to_string());
            }
        }
    }

    let body = decode_body(rest, transfer_encoding.as_deref(), content_length, url)?;
    Ok((status, location, body))
}

/// Turn the raw bytes after the header block into the message body, honouring
/// `Transfer-Encoding: chunked` (which wins over `Content-Length`) and
/// `Content-Length`.
fn decode_body(
    rest: &[u8],
    transfer_encoding: Option<&str>,
    content_length: Option<usize>,
    url: &str,
) -> Result<Vec<u8>> {
    match transfer_encoding {
        Some(encoding) if is_chunked(encoding) => return decode_chunked(rest, url),
        Some(encoding) if !is_identity(encoding) => {
            bail!("unsupported Transfer-Encoding `{encoding}` from {url}");
        }
        _ => {}
    }
    if let Some(length) = content_length {
        if rest.len() < length {
            bail!(
                "truncated body from {url}: expected {length} bytes, got {}",
                rest.len()
            );
        }
        return Ok(rest[..length].to_vec());
    }
    Ok(rest.to_vec())
}

/// True when the last (and therefore active) transfer coding is `chunked`.
fn is_chunked(transfer_encoding: &str) -> bool {
    last_coding(transfer_encoding).is_some_and(|coding| coding.eq_ignore_ascii_case("chunked"))
}

/// `identity`, or an absent/empty coding, means no transfer framing is applied.
fn is_identity(transfer_encoding: &str) -> bool {
    match last_coding(transfer_encoding) {
        Some(coding) => coding.eq_ignore_ascii_case("identity"),
        None => true,
    }
}

fn last_coding(transfer_encoding: &str) -> Option<&str> {
    transfer_encoding
        .split(',')
        .map(str::trim)
        .rfind(|coding| !coding.is_empty())
}

/// Decode a `Transfer-Encoding: chunked` body into its concatenated payload.
fn decode_chunked(mut rest: &[u8], url: &str) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = find_crlf(rest)
            .with_context(|| format!("malformed chunked body from {url}: missing chunk header"))?;
        let size_line = std::str::from_utf8(&rest[..line_end])
            .with_context(|| format!("non-UTF-8 chunk header from {url}"))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .with_context(|| format!("invalid chunk size `{size_hex}` from {url}"))?;
        rest = &rest[line_end + 2..];

        if size == 0 {
            // Skip optional trailers up to the terminating blank line.
            loop {
                let trailer_end = find_crlf(rest)
                    .with_context(|| format!("malformed chunked trailers from {url}"))?;
                let trailer = &rest[..trailer_end];
                rest = &rest[trailer_end + 2..];
                if trailer.is_empty() {
                    break;
                }
            }
            return Ok(body);
        }

        if rest.len() < size {
            bail!("truncated chunked body from {url}: need {size} bytes");
        }
        body.extend_from_slice(&rest[..size]);
        rest = &rest[size..];

        if !rest.starts_with(b"\r\n") {
            bail!("missing CRLF after chunk from {url}");
        }
        rest = &rest[2..];
    }
}

fn find_crlf(data: &[u8]) -> Option<usize> {
    data.windows(2).position(|window| window == b"\r\n")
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

    #[test]
    fn decodes_content_length_and_chunked() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n";
        let (status, _loc, body) = response_body(head, b"hello world", "https://x").unwrap();
        assert_eq!((status, body.as_slice()), (200, b"hello".as_slice()));

        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n";
        let rest = b"3\r\nfoo\r\n3\r\nbar\r\n0\r\n\r\n";
        let (_status, _loc, body) = response_body(head, rest, "https://x").unwrap();
        assert_eq!(body, b"foobar");

        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n";
        let (_status, _loc, body) = response_body(head, rest, "https://x").unwrap();
        assert_eq!(body, b"foobar");

        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n";
        let (_status, _loc, body) = response_body(head, rest, "https://x").unwrap();
        assert_eq!(body, b"foobar");

        // `identity` applies no framing, so Content-Length still governs.
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: identity\r\nContent-Length: 3\r\n";
        let (_status, _loc, body) = response_body(head, b"abcxx", "https://x").unwrap();
        assert_eq!(body, b"abc");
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
        // `get` re-checks the scheme after resolving each Location, so these
        // calls exercise exactly the redirect guard.
        let downgrade = resolve_location("https://x/a/b", "http://down.example/z").unwrap();
        assert!(enforce_scheme(&downgrade, true).is_err());

        let upgrade = resolve_location("https://x/a/b", "https://up.example/z").unwrap();
        assert!(enforce_scheme(&upgrade, true).is_ok());

        // A protocol-relative Location inherits the origin scheme.
        let relative = resolve_location("https://x/a/b", "//cdn.example/z").unwrap();
        assert!(enforce_scheme(&relative, true).is_ok());
    }

    #[test]
    fn resolves_protocol_relative_redirects() {
        assert_eq!(
            resolve_location("https://x/a/b", "//cdn.example/z").unwrap(),
            "https://cdn.example/z"
        );
        assert_eq!(
            resolve_location("http://x/a/b", "//cdn.example").unwrap(),
            "http://cdn.example"
        );
        assert_eq!(
            resolve_location("https://x/a/b", "/root").unwrap(),
            "https://x/root"
        );
        assert_eq!(
            resolve_location("https://x/a/b", "c").unwrap(),
            "https://x/a/c"
        );
        assert_eq!(
            resolve_location("https://x/a/b", "https://y/z").unwrap(),
            "https://y/z"
        );
    }

    #[test]
    fn chunked_http_get_round_trips() {
        use std::io::BufRead;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(sock.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
            )
            .unwrap();
        });

        let client = NetHttpClient::new().unwrap();
        let body = client
            .get(&format!("http://127.0.0.1:{port}/chunked"))
            .unwrap();
        assert_eq!(body, b"hello world");
        server.join().unwrap();
    }
}
