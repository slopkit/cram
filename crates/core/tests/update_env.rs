//! Integration test for the `CRAM_UPDATE_URL` override of the manifest's update
//! base. Runs in its own process so mutating the environment cannot race with
//! unit tests.

use cram_core::manifest::{
    fingerprint, BinarySpec, Compat, GcPolicy, Manifest, StoreSpec, UpdateSpec, SCHEMA_VERSION,
};
use cram_core::settings::Ref;
use cram_core::update::{self, UpdateOptions};
use std::io::Write;

fn manifest(version: &str, base: &str, public_key: Option<String>) -> Manifest {
    Manifest {
        schema_version: SCHEMA_VERSION,
        name: "demo".into(),
        version: version.into(),
        store: StoreSpec {
            universe: "standard".into(),
        },
        payload: Vec::new(),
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
        fingerprint: fingerprint("demo", version, &[]),
        gc: GcPolicy { max_age_days: 30 },
        licenses: Vec::new(),
        update: Some(UpdateSpec {
            base: base.into(),
            public_key,
        }),
        signatures: Vec::new(),
        signers: Vec::new(),
    }
}

fn artifact(manifest: &Manifest) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(
            cram_core::artifact::MANIFEST_MEMBER,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
    writer
        .write_all(&manifest.to_json_bytes_pretty().unwrap())
        .unwrap();
    let zip = writer.finish().unwrap().into_inner();
    cram_core::artifact::assemble(b"#!fake-launcher\n", &zip)
}

/// A build baked for production still updates from the local target named by
/// `CRAM_UPDATE_URL`, and a dev-signed update verifies against its own pinned
/// key (the override moves where updates come from, not whom they must be
/// signed by).
#[test]
fn env_override_redirects_update_and_keeps_signature_pinning() {
    let dir = tempfile::tempdir().unwrap();
    let self_path = dir.path().join("demo");
    std::fs::write(&self_path, b"old binary").unwrap();

    // The local target: <root>/channels/dev is the artifact itself.
    let root = dir.path().join("target");
    std::fs::create_dir_all(root.join("channels")).unwrap();
    let (secret, _) = cram_core::sign::ensure_dev_keypair(&dir.path().join("keys")).unwrap();
    let public_key = cram_core::sign::public_key_of(&secret).unwrap();

    let mut next = manifest("0.5.0-dev.1", "", None);
    next.signatures
        .push(cram_core::sign::sign_fingerprint(&secret, &next.fingerprint).unwrap());
    next.signers.push(public_key.clone());
    let bytes = artifact(&next);

    // Serve it over HTTP from a thread.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = bytes.clone();
    let server = std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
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
        assert!(
            request.starts_with("GET /.well-known/cram/channels/dev "),
            "{request}"
        );
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            served.len()
        );
        sock.write_all(head.as_bytes()).unwrap();
        sock.write_all(&served).unwrap();
    });

    // The running app was baked for production: an unreachable https base and
    // the dev key pinned (as a dev build would).
    let installed = manifest(
        "0.5.0-dev.0",
        "https://prod.invalid/.well-known/cram",
        Some(public_key),
    );
    std::env::set_var(
        "CRAM_UPDATE_URL",
        format!("http://127.0.0.1:{port}/.well-known/cram/"),
    );
    let result = update::run(
        &self_path,
        &installed,
        &UpdateOptions {
            reference: Some(Ref::Channel("dev".into())),
            skip_signature: false,
        },
    );
    std::env::remove_var("CRAM_UPDATE_URL");
    result.unwrap();
    server.join().unwrap();
    assert_eq!(std::fs::read(&self_path).unwrap(), bytes);

    // Without the override the baked base is used again.
    let err = update::run(
        &self_path,
        &installed,
        &UpdateOptions {
            reference: Some(Ref::Channel("dev".into())),
            skip_signature: false,
        },
    );
    assert!(err.is_err());
}
