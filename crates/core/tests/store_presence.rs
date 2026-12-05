//! Characterization of the "is this store path present?" decision that
//! extraction and the runtime's `prepare_store` share.
//!
//! Runs in its own test binary because it reads `CRAM_DATA_HOME`
//! process-wide, like `extract.rs` and `partial_store.rs`. One test, because
//! two would race on that variable.

use cram_core::manifest::{
    BinarySpec, Compat, GcPolicy, Manifest, PayloadEntry, StoreSpec, SCHEMA_VERSION,
};
use cram_core::{db, store};

fn manifest(payload: Vec<PayloadEntry>) -> Manifest {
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
        fingerprint: "sha256:test".into(),
        gc: GcPolicy { max_age_days: 30 },
        licenses: Vec::new(),
        update: None,
        signatures: Vec::new(),
        signers: Vec::new(),
    }
}

fn sri(byte: u8) -> String {
    use base64::Engine as _;
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode([byte; 32])
    )
}

fn entry(path: &str, nar_hash: &str) -> PayloadEntry {
    PayloadEntry {
        path: path.to_string(),
        nar_hash: nar_hash.to_string(),
        nar_size: 0,
        member: String::new(),
        references: Vec::new(),
    }
}

#[test]
fn presence_needs_the_private_target_and_a_matching_db_row() {
    let data_home = tempfile::tempdir().unwrap();
    std::env::set_var("CRAM_DATA_HOME", data_home.path());

    let base = "dddddddddddddddddddddddddddddddd-presence-1.0";
    let path = format!("/nix/store/{base}");
    let present = entry(&path, &sri(9));
    let current = manifest(vec![present.clone()]);

    // Nothing on disk, no DB row: missing in both views.
    assert_eq!(store::missing_entries(&current).len(), 1);
    assert_eq!(store::private_missing_entries(&current).len(), 1);

    // A target directory left by a killed extraction is not presence: the DB
    // row is what marks completion, so both views still call it missing.
    let target = store::store_dir().unwrap().join(base);
    std::fs::create_dir_all(&target).unwrap();
    assert_eq!(store::missing_entries(&current).len(), 1);
    assert_eq!(store::private_missing_entries(&current).len(), 1);

    // Registered with the hash the manifest declares: present in both views.
    db::register_paths(&store::db_path().unwrap(), &[&present]).unwrap();
    assert!(store::missing_entries(&current).is_empty());
    assert!(store::private_missing_entries(&current).is_empty());

    // A different hash in the manifest means the extracted path is stale.
    let stale = manifest(vec![entry(&path, &sri(3))]);
    assert_eq!(store::missing_entries(&stale).len(), 1);
    assert_eq!(store::private_missing_entries(&stale).len(), 1);

    // A path that exists outside the private store counts as present only for
    // the mixed (system-store) view; private-store mode re-extracts it.
    let system = tempfile::tempdir().unwrap();
    let system_path = system.path().to_string_lossy().into_owned();
    let outside = manifest(vec![entry(&system_path, &sri(9))]);
    assert!(store::missing_entries(&outside).is_empty());
    assert_eq!(store::private_missing_entries(&outside).len(), 1);
}
