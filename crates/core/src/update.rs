//! `app update`: fetch a replacement artifact, validate it, and atomically
//! replace the running executable.
//!
//! An HTTP(S) base resolves the configured `Ref` (channel or version) and
//! follows a one-hop URL pointer when the response is not itself an artifact.
//! Integrity (fingerprint and NAR hashes) is always enforced. Signature
//! verification is required whenever the app pins public keys;
//! `--skip-signature` opts out of that authenticity check only.
//!
//! `CRAM_UPDATE_URL` overrides the manifest's update base (see
//! [`settings::update_base_override`]), and an update whose fingerprint equals
//! the running artifact's is a no-op rather than a rewrite.

use crate::artifact;
use crate::http::{is_http, is_https, NetHttpClient};
use crate::manifest::Manifest;
use crate::settings;
use anyhow::{bail, Context, Result};
use std::io::Cursor;
use std::path::Path;

/// Options for a single `update` invocation.
#[derive(Debug, Clone, Default)]
pub struct UpdateOptions {
    /// The reference to resolve; `None` falls back to the install's settings.
    pub reference: Option<settings::Ref>,
    /// Skip authenticity (signature) checks. Integrity checks still run.
    pub skip_signature: bool,
}

pub fn run(self_path: &Path, manifest: &Manifest, opts: &UpdateOptions) -> Result<()> {
    let spec = manifest
        .update
        .as_ref()
        .context("this app does not define an update source")?;

    let reference = match &opts.reference {
        Some(reference) => reference.clone(),
        // A missing settings file yields `Settings::default()` (the stable
        // channel); a present-but-unreadable/corrupt one is a real error.
        None => settings::load(&manifest.name)?.reference(),
    };

    let base = settings::update_base_override().unwrap_or_else(|| spec.base.clone());
    let (bytes, signature) = fetch_update(&base, &reference)?;

    let mut cursor = Cursor::new(&bytes);
    let new_manifest =
        artifact::read_manifest(&mut cursor).context("downloaded file is not an artifact")?;
    if new_manifest.name != manifest.name {
        bail!(
            "update name mismatch: got `{}`, expected `{}`",
            new_manifest.name,
            manifest.name
        );
    }

    // Integrity: the fingerprint must cover the payload that actually shipped,
    // and every embedded NAR must match its declared hash.
    crate::verify::integrity(&new_manifest, &mut Cursor::new(&bytes))?;

    // Authenticity: if the app pins a trusted key, a valid signature is required
    // unless the caller explicitly opted out.
    if !opts.skip_signature && !spec.trusted_keys.is_empty() {
        let signature = signature
            .fetch()
            .context("this app needs a signature on its updates")?;
        crate::sign::verify(&spec.trusted_keys, &bytes, &signature)
            .context("this update is not signed by the makers of the app")?;
    }

    // Same fingerprint means same name, version and payload: nothing to do.
    if new_manifest.fingerprint == manifest.fingerprint {
        if std::env::var_os("CRAM_QUIET").is_none() {
            eprintln!(
                "cram: {} {} is already up to date",
                manifest.name, manifest.version
            );
        }
        return Ok(());
    }

    replace(self_path, &bytes)?;
    if std::env::var_os("CRAM_QUIET").is_none() {
        eprintln!(
            "cram: updated {} {} -> {}",
            manifest.name, manifest.version, new_manifest.version
        );
    }
    Ok(())
}

/// What an installed copy would get from `base` for `reference`, checked as it
/// checks an update: the artifact's bytes. A release that sends copies to
/// another address asks this first, because a copy that moved to an address
/// without an answer never gets another update.
pub fn offered(
    base: &str,
    reference: &settings::Ref,
    name: &str,
    trusted_keys: &[String],
) -> Result<Vec<u8>> {
    let (bytes, signature) = fetch_update(base, reference)?;
    let manifest = artifact::read_manifest(&mut Cursor::new(&bytes))
        .context("it does not offer a cram app")?;
    if manifest.name != name {
        bail!("it offers `{}`, not `{name}`", manifest.name);
    }
    crate::verify::integrity(&manifest, &mut Cursor::new(&bytes))?;
    if !trusted_keys.is_empty() {
        crate::sign::verify(trusted_keys, &bytes, &signature.fetch()?)?;
    }
    Ok(bytes)
}

/// Where the signature of a fetched artifact is: next to the artifact.
struct SignatureSource {
    url: String,
    client: Option<NetHttpClient>,
}

impl SignatureSource {
    fn next_to(artifact: &str, client: Option<NetHttpClient>) -> Self {
        Self {
            url: format!("{artifact}{}", crate::sign::SUFFIX),
            client,
        }
    }

    fn fetch(&self) -> Result<String> {
        let bytes = match &self.client {
            Some(client) => client.get(&self.url)?,
            None => fetch(&self.url)?,
        };
        String::from_utf8(bytes).context("the signature is not text")
    }
}

/// Fetch the artifact for `reference`, resolving a one-hop URL pointer when the
/// base is served over HTTP(S).
fn fetch_update(base: &str, reference: &settings::Ref) -> Result<(Vec<u8>, SignatureSource)> {
    if !is_http(base) {
        return Ok((fetch(base)?, SignatureSource::next_to(base, None)));
    }

    // An `https` base sets the scheme floor: neither the pointer nor any
    // followed redirect may drop to plain `http`.
    let require_https = is_https(base);
    let client = NetHttpClient::with_https_required(require_https)?;
    let url = reference.url(base);
    let bytes = client.get(&url)?;
    if artifact::looks_like_artifact(&bytes) {
        return Ok((bytes, SignatureSource::next_to(&url, Some(client))));
    }

    // A non-artifact body is a pointer to the real artifact URL.
    let pointer = std::str::from_utf8(&bytes)
        .context("update pointer is not valid UTF-8")?
        .trim();
    if pointer.is_empty() {
        bail!(
            "update source returned an empty pointer for {}",
            reference.url(base)
        );
    }
    check_pointer(pointer, require_https)?;
    Ok((
        client.get(pointer)?,
        SignatureSource::next_to(pointer, Some(client)),
    ))
}

/// Validate a pointer target: it must be HTTP(S), and must not downgrade below
/// an `https` base.
fn check_pointer(pointer: &str, require_https: bool) -> Result<()> {
    if !is_http(pointer) {
        bail!("update source returned a non-http(s) pointer: `{pointer}`");
    }
    if require_https && !is_https(pointer) {
        bail!("update source returned an http pointer for an https base: `{pointer}`");
    }
    Ok(())
}

/// Directly read a non-HTTP update source.
fn fetch(url: &str) -> Result<Vec<u8>> {
    if let Some(path) = url.strip_prefix("file://") {
        return std::fs::read(path).with_context(|| format!("reading update from {path}"));
    }
    std::fs::read(url).with_context(|| format!("reading update from {url}"))
}

fn replace(self_path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = self_path
        .parent()
        .context("running executable has no parent directory")?;
    let file_name = self_path
        .file_name()
        .context("running executable has no file name")?;
    let tmp = dir.join(format!(".{}.new", file_name.to_string_lossy()));

    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&tmp)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&tmp, perms)?;
    }
    // Renaming over the running executable is safe on Linux: the running inode
    // stays alive until the process exits.
    std::fs::rename(&tmp, self_path)
        .with_context(|| format!("atomically replacing {}", self_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{
        BinarySpec, Compat, GcPolicy, Manifest, PayloadEntry, StoreSpec, UpdateSpec, SCHEMA_VERSION,
    };
    use std::io::Write;

    /// Explicit `stable` reference: keeps tests independent of the real `$HOME`.
    fn stable() -> UpdateOptions {
        UpdateOptions {
            reference: Some(settings::Ref::Channel("stable".into())),
            skip_signature: false,
        }
    }

    fn manifest_with_update(url: &str) -> Manifest {
        let payload: Vec<crate::manifest::PayloadEntry> = Vec::new();
        let fingerprint = crate::manifest::fingerprint("demo", "1.0.0", &payload);
        Manifest {
            schema_version: SCHEMA_VERSION,
            name: "demo".into(),
            version: "1.0.0".into(),
            store: StoreSpec {
                universe: "standard".into(),
            },
            payload,
            binary: BinarySpec {
                path: "/nix/store/x/bin/x".into(),
                argv: Vec::new(),
                cwd: None,
                relocatable: false,
            },
            services: None,
            env: Default::default(),
            compat: Compat {
                arch: "x86_64".into(),
                glibc_min: "2.17".into(),
            },
            fingerprint,
            gc: GcPolicy { max_age_days: 30 },
            licenses: Vec::new(),
            update: Some(UpdateSpec {
                base: url.into(),
                trusted_keys: Vec::new(),
            }),
        }
    }

    /// The currently running app: same shape as an update, one version behind,
    /// so a fetched update is never mistaken for "already up to date".
    fn installed_with_update(url: &str) -> Manifest {
        let mut manifest = manifest_with_update(url);
        manifest.version = "0.9.0".into();
        manifest.fingerprint =
            crate::manifest::fingerprint(&manifest.name, &manifest.version, &manifest.payload);
        manifest
    }

    fn artifact_bytes(manifest: &Manifest) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        writer
            .start_file(
                artifact::MANIFEST_MEMBER,
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .unwrap();
        writer
            .write_all(&manifest.to_json_bytes_pretty().unwrap())
            .unwrap();
        let zip = writer.finish().unwrap().into_inner();
        artifact::assemble(b"#!fake-launcher\n", &zip)
    }

    /// Build an artifact whose ZIP carries `manifest.json` plus one extra
    /// member, so payload verification has something to inspect.
    fn artifact_with_member(manifest: &Manifest, member: &str, bytes: &[u8]) -> Vec<u8> {
        use zip::write::SimpleFileOptions;
        use zip::CompressionMethod;
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer
            .start_file(artifact::MANIFEST_MEMBER, stored)
            .unwrap();
        writer
            .write_all(&manifest.to_json_bytes_pretty().unwrap())
            .unwrap();
        writer.start_file(member, stored).unwrap();
        writer.write_all(bytes).unwrap();
        let zip = writer.finish().unwrap().into_inner();
        artifact::assemble(b"#!fake-launcher\n", &zip)
    }

    #[test]
    fn updates_from_file_url_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        let new_manifest = manifest_with_update("");
        let bytes = artifact_bytes(&new_manifest);
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let manifest = installed_with_update(&format!("file://{}", src.display()));
        run(&self_path, &manifest, &stable()).unwrap();

        assert_eq!(std::fs::read(&self_path).unwrap(), bytes);
    }

    #[test]
    fn unchanged_fingerprint_is_a_noop() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"running binary").unwrap();

        // The "update" is byte-for-byte the same release as the running app.
        let bytes = artifact_bytes(&manifest_with_update(""));
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let manifest = manifest_with_update(&format!("file://{}", src.display()));
        run(&self_path, &manifest, &stable()).unwrap();
        assert_eq!(std::fs::read(&self_path).unwrap(), b"running binary");
    }

    #[test]
    fn signed_update_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old").unwrap();
        let mut manifest = manifest_with_update("file:///nonexistent");
        manifest.update.as_mut().unwrap().trusted_keys = vec![test_key(1).1];
        assert!(run(&self_path, &manifest, &stable()).is_err());
    }

    use crate::sign::tests::{test_key, test_sign};

    /// Offer `bytes` with `signature` as the update of an app that trusts `keys`.
    fn offer(bytes: &[u8], signature: Option<&str>, keys: &[&str]) -> Result<()> {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();
        let src = dir.path().join("demo-new");
        std::fs::write(&src, bytes).unwrap();
        if let Some(signature) = signature {
            std::fs::write(dir.path().join("demo-new.sig"), signature).unwrap();
        }
        let mut installed = installed_with_update(&format!("file://{}", src.display()));
        installed.update.as_mut().unwrap().trusted_keys =
            keys.iter().map(|key| key.to_string()).collect();
        let result = run(&self_path, &installed, &stable());
        let now = std::fs::read(&self_path).unwrap();
        assert_eq!(now, if result.is_ok() { bytes } else { b"old binary" });
        result
    }

    #[test]
    fn installs_only_what_a_trusted_key_signed() {
        let (key, public) = test_key(1);
        let (_, next) = test_key(2);
        let bytes = artifact_bytes(&manifest_with_update(""));
        let signature = test_sign(&key, crate::sign::NAMESPACE, &bytes);
        offer(&bytes, Some(&signature), &[&public]).unwrap();
        offer(&bytes, Some(&signature), &[&next, &public]).unwrap();

        let err = |result: Result<()>| format!("{:#}", result.unwrap_err());
        let foreign = err(offer(&bytes, Some(&signature), &[&next]));
        assert!(foreign.contains("not trusted"), "{foreign}");
        let missing = err(offer(&bytes, None, &[&public]));
        assert!(missing.contains("needs a signature"), "{missing}");
    }

    #[test]
    fn the_signature_covers_the_launcher() {
        let (key, public) = test_key(1);
        let bytes = artifact_bytes(&manifest_with_update(""));
        let signature = test_sign(&key, crate::sign::NAMESPACE, &bytes);
        let launcher = b"#!fake-launcher";
        assert!(bytes.starts_with(launcher));
        let evil = [b"#!evil-launcher", &bytes[launcher.len()..]].concat();
        let err = format!(
            "{:#}",
            offer(&evil, Some(&signature), &[&public]).unwrap_err()
        );
        assert!(err.contains("does not match the file"), "{err}");
    }

    #[test]
    fn a_signed_update_still_needs_an_intact_payload() {
        let (key, public) = test_key(1);
        let mut manifest = manifest_with_update("");
        manifest.fingerprint = "sha256:not-the-payload".into();
        let bytes = artifact_bytes(&manifest);
        let signature = test_sign(&key, crate::sign::NAMESPACE, &bytes);
        assert!(offer(&bytes, Some(&signature), &[&public]).is_err());
    }

    #[test]
    fn https_base_refuses_http_pointer() {
        // The floor derived from an `https` base rejects a plain-http pointer.
        assert!(check_pointer("http://cdn.example/demo", true).is_err());
        assert!(check_pointer("https://cdn.example/demo", true).is_ok());
        // An `http` base allows either scheme.
        assert!(check_pointer("http://cdn.example/demo", false).is_ok());
        // Non-http pointers are always rejected, and scheme checks are
        // case-insensitive.
        assert!(check_pointer("file:///tmp/demo", false).is_err());
        assert!(check_pointer("HTTPS://cdn.example/demo", true).is_ok());
    }

    #[test]
    fn skip_signature_still_rejects_bad_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        // The embedded fingerprint does not cover the (empty) payload.
        let mut manifest = manifest_with_update("");
        manifest.fingerprint = "sha256:not-the-payload".into();
        let bytes = artifact_bytes(&manifest);
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let installed = installed_with_update(&format!("file://{}", src.display()));
        let opts = UpdateOptions {
            reference: Some(settings::Ref::Channel("stable".into())),
            skip_signature: true,
        };
        assert!(run(&self_path, &installed, &opts).is_err());
        assert_eq!(std::fs::read(&self_path).unwrap(), b"old binary");
    }

    #[test]
    fn skip_signature_still_rejects_bad_nar() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        let member = "payload/aaaa-demo.nar.zst";
        let nar = b"a NAR that does not match its declared hash".to_vec();
        let compressed = zstd::encode_all(&nar[..], 3).unwrap();

        // A valid fingerprint over the declared (wrong) NAR hash, so only the
        // NAR hash check stands between the bytes and replacement.
        let mut manifest = manifest_with_update("");
        manifest.payload = vec![PayloadEntry {
            path: "/nix/store/aaaa-demo".into(),
            nar_hash: "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            nar_size: nar.len() as u64,
            member: member.into(),
            references: Vec::new(),
        }];
        manifest.fingerprint =
            crate::manifest::fingerprint(&manifest.name, &manifest.version, &manifest.payload);
        let bytes = artifact_with_member(&manifest, member, &compressed);
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let installed = installed_with_update(&format!("file://{}", src.display()));
        let opts = UpdateOptions {
            reference: Some(settings::Ref::Channel("stable".into())),
            skip_signature: true,
        };
        assert!(run(&self_path, &installed, &opts).is_err());
        assert_eq!(std::fs::read(&self_path).unwrap(), b"old binary");
    }

    #[test]
    fn follows_pointer_chain_over_http() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;

        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        let bytes = artifact_bytes(&manifest_with_update(""));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let pointer = format!("{base}/real");

        // Serve /channels/stable -> pointer URL, then /real -> artifact bytes.
        let artifact = bytes.clone();
        let server = std::thread::spawn(move || {
            let responses = [
                ("/channels/stable".to_string(), pointer.into_bytes()),
                ("/real".to_string(), artifact),
            ];
            for (path, body) in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(sock.try_clone().unwrap());
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(request.starts_with(&format!("GET {path} ")), "{request}");
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                sock.write_all(head.as_bytes()).unwrap();
                sock.write_all(&body).unwrap();
            }
        });

        let manifest = installed_with_update(&base);
        run(
            &self_path,
            &manifest,
            &UpdateOptions {
                reference: Some(crate::settings::Ref::Channel("stable".into())),
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(std::fs::read(&self_path).unwrap(), bytes);
        server.join().unwrap();
    }

    #[test]
    fn skips_signature_only_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let self_path = dir.path().join("demo");
        std::fs::write(&self_path, b"old binary").unwrap();

        // An unsigned artifact with a pinned key must fail closed by default.
        let bytes = artifact_bytes(&manifest_with_update(""));
        let src = dir.path().join("demo-new");
        std::fs::write(&src, &bytes).unwrap();

        let mut installed = installed_with_update(&format!("file://{}", src.display()));
        installed.update.as_mut().unwrap().trusted_keys = vec![test_key(1).1];
        assert!(run(&self_path, &installed, &stable()).is_err());
        assert_eq!(std::fs::read(&self_path).unwrap(), b"old binary");

        run(
            &self_path,
            &installed,
            &UpdateOptions {
                skip_signature: true,
                ..stable()
            },
        )
        .unwrap();
        assert_eq!(std::fs::read(&self_path).unwrap(), bytes);
    }
}
