//! A minimal read-only static file server for a local release target.
//!
//! It serves a `local-dir` target's web root over plain HTTP on loopback, which
//! is all `app update` needs: `GET`/`HEAD`, `Content-Length`, close after each
//! response.

use anyhow::{Context, Result};
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

pub struct Server {
    pub port: u16,
}

impl Server {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

/// Bind loopback (preferring `port` so URLs stay stable across restarts, else
/// any free port) and serve `root` on background threads for the life of the
/// process.
pub fn spawn(root: PathBuf, port: Option<u16>) -> Result<Server> {
    let listener = match port {
        Some(port) => TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .or_else(|_| TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))),
        None => TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))),
    }
    .context("binding the local release server")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || {
                let _ = handle(stream, &root);
            });
        }
    });
    Ok(Server { port })
}

/// Serve `root` until the process is stopped (`cram serve`).
pub fn run(root: PathBuf, port: Option<u16>) -> Result<()> {
    let server = spawn(root.clone(), port)?;
    eprintln!("cram: serving {} at {}", root.display(), server.url());
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn handle(stream: TcpStream, root: &Path) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(60)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    // Drain the headers; nothing in them matters.
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }
    let mut stream = stream;
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    if method != "GET" && method != "HEAD" {
        return respond(&mut stream, 405, "Method Not Allowed", b"", false);
    }
    match resolve(root, target) {
        Some(path) if path.is_file() => {
            let len = std::fs::metadata(&path)?.len();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(head.as_bytes())?;
            if method == "GET" {
                let mut file = std::fs::File::open(&path)?;
                std::io::copy(&mut file, &mut stream)?;
            }
            Ok(())
        }
        _ => respond(
            &mut stream,
            404,
            "Not Found",
            b"not found\n",
            method == "GET",
        ),
    }
}

fn respond(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    body: &[u8],
    send_body: bool,
) -> Result<()> {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if send_body {
        stream.write_all(body)?;
    }
    Ok(())
}

/// Map a request target to a file below `root`, refusing anything that is not
/// a plain relative path (no `..`, no absolute components).
fn resolve(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?;
    if path.contains('\0') || path.contains('%') || path.contains('\\') {
        return None;
    }
    let mut out = root.to_path_buf();
    for component in Path::new(path.trim_start_matches('/')).components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn get(port: u16, method: &str, path: &str) -> (String, Vec<u8>) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8_lossy(&raw[..split]).into_owned(),
            raw[split + 4..].to_vec(),
        )
    }

    #[test]
    fn serves_files_and_refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join(".well-known/cram/channels")).unwrap();
        std::fs::write(root.join(".well-known/cram/channels/dev"), b"POINTER").unwrap();
        std::fs::write(dir.path().join("secret"), b"nope").unwrap();

        let server = spawn(root, None).unwrap();
        let (head, body) = get(server.port, "GET", "/.well-known/cram/channels/dev");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Length: 7"));
        assert_eq!(body, b"POINTER");

        let (head, body) = get(server.port, "HEAD", "/.well-known/cram/channels/dev");
        assert!(head.starts_with("HTTP/1.1 200"));
        assert!(body.is_empty());

        assert!(get(server.port, "GET", "/missing")
            .0
            .starts_with("HTTP/1.1 404"));
        assert!(get(server.port, "GET", "/../secret")
            .0
            .starts_with("HTTP/1.1 404"));
        assert!(get(server.port, "GET", "/.well-known/cram")
            .0
            .starts_with("HTTP/1.1 404"));
        assert!(get(server.port, "POST", "/x").0.starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn prefers_the_requested_port_when_free() {
        let dir = tempfile::tempdir().unwrap();
        let probe = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        assert_eq!(
            spawn(dir.path().to_path_buf(), Some(port)).unwrap().port,
            port
        );
    }
}
