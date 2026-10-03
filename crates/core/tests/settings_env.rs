//! Integration test for environment overrides of the install ref. Runs in its
//! own process so mutating `CRAM_CHANNEL`/`CRAM_VERSION` cannot race with the
//! unit tests in `settings.rs`; the two cases run sequentially in one test so
//! they cannot race with each other either.

use cram_core::settings::{self, Ref, Settings};

/// Spec §2: env vars override the file, replacing the whole ref.
#[test]
fn env_overrides_replace_the_whole_ref() {
    let home = tempfile::tempdir().unwrap();

    // A file-pinned version must not survive a `CRAM_CHANNEL` override.
    settings::save_to(
        home.path(),
        "demo",
        &Settings {
            channel: None,
            version: Some("1.2.3".into()),
        },
    )
    .unwrap();
    std::env::remove_var("CRAM_VERSION");
    std::env::set_var("CRAM_CHANNEL", "beta");
    let loaded = settings::load_from(home.path(), "demo").unwrap();
    std::env::remove_var("CRAM_CHANNEL");
    assert_eq!(loaded.reference(), Ref::Channel("beta".into()));
    assert_eq!(loaded.version, None);

    // The symmetric case: a file-pinned channel must not survive a
    // `CRAM_VERSION` override.
    settings::save_to(
        home.path(),
        "demo",
        &Settings {
            channel: Some("beta".into()),
            version: None,
        },
    )
    .unwrap();
    std::env::remove_var("CRAM_CHANNEL");
    std::env::set_var("CRAM_VERSION", "9.9.9");
    let loaded = settings::load_from(home.path(), "demo").unwrap();
    std::env::remove_var("CRAM_VERSION");
    assert_eq!(loaded.reference(), Ref::Version("9.9.9".into()));
    assert_eq!(loaded.channel, None);
}
