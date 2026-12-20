//! `cram analytics [on|off]` writes the opt-out to an isolated config dir.

use std::path::Path;
use std::process::Command;

fn cram(home: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(args)
        .env_remove("DO_NOT_TRACK")
        .env_remove("SLOPKIT_ANALYTICS")
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("HOME", home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn analytics_off_persists_and_on_restores() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(cram(home.path(), &["analytics"]), "analytics: on\n");
    assert_eq!(cram(home.path(), &["analytics", "off"]), "analytics: off\n");
    assert_eq!(cram(home.path(), &["analytics"]), "analytics: off\n");
    let config = home.path().join("config/cram/analytics.toml");
    assert_eq!(
        std::fs::read_to_string(config).unwrap(),
        "enabled = false\n"
    );
    assert_eq!(cram(home.path(), &["analytics", "on"]), "analytics: on\n");
    // `analytics` is never itself recorded, so no install id is created.
    assert!(!home.path().join("data/cram").exists());
}

#[test]
fn analytics_rejects_other_actions() {
    let out = Command::new(env!("CARGO_BIN_EXE_cram"))
        .args(["analytics", "maybe"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
