//! Write a Nix-compatible store database (schema version 10).
//!
//! Nix keeps the schema version in a sibling `schema` file, not in
//! `PRAGMA user_version`, so both are written here.

use crate::manifest::PayloadEntry;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Nix store schema version this writer targets.
pub const SCHEMA_VERSION: i32 = 10;

const SCHEMA_SQL: &str = r#"
create table if not exists ValidPaths (
    id               integer primary key autoincrement not null,
    path             text unique not null,
    hash             text not null,
    registrationTime integer not null,
    deriver          text,
    narSize          integer,
    ultimate         integer,
    sigs             text,
    ca               text
);
create table if not exists Refs (
    referrer  integer not null,
    reference integer not null,
    primary key (referrer, reference),
    foreign key (referrer) references ValidPaths(id) on delete cascade,
    foreign key (reference) references ValidPaths(id) on delete restrict
);
create index if not exists IndexReferrer on Refs(referrer);
create index if not exists IndexReference on Refs(reference);
create trigger if not exists DeleteSelfRefs before delete on ValidPaths
  begin delete from Refs where referrer = old.id and reference = old.id; end;
create table if not exists DerivationOutputs (
    drv  integer not null,
    id   text not null,
    path text not null,
    primary key (drv, id),
    foreign key (drv) references ValidPaths(id) on delete cascade
);
"#;

/// Convert an SRI hash (`sha256-<base64>`) to Nix's DB format (`sha256:<hex>`).
fn sri_to_db_hash(sri: &str) -> Result<String> {
    use base64::Engine as _;
    let (algo, encoded) = sri
        .split_once('-')
        .with_context(|| format!("unexpected nar hash format `{sri}`"))?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .with_context(|| format!("nar hash `{sri}` is not valid base64"))?;
    Ok(format!("{algo}:{}", hex::encode(bytes)))
}

/// Whether `path` is registered in the private store with exactly `nar_hash`.
///
/// A directory can exist without being complete: extraction creates the target
/// before unpacking the NAR, so a crash or a killed first run leaves an empty
/// or partial store path. Treating that as "present" makes every later run skip
/// it forever. The store DB is the completion marker.
pub fn is_registered(db_path: &Path, path: &str, nar_hash_sri: &str) -> Result<bool> {
    match StoreDb::open(db_path)? {
        Some(db) => db.is_registered(path, nar_hash_sri),
        None => Ok(false),
    }
}

/// The store DB, opened once for a caller that asks about many paths.
///
/// Presence is asked per payload entry, and a launch may have hundreds. Opening
/// SQLite once per entry would make the check cost one connection per path.
pub(crate) struct StoreDb {
    conn: Connection,
}

impl StoreDb {
    /// Open the store DB. `None` means it does not exist yet, so nothing can be
    /// registered and every path is missing.
    pub(crate) fn open(db_path: &Path) -> Result<Option<Self>> {
        if !db_path.is_file() {
            return Ok(None);
        }
        let conn = Connection::open(db_path)
            .with_context(|| format!("opening store DB {}", db_path.display()))?;
        Ok(Some(Self { conn }))
    }

    /// Whether `path` is registered with exactly `nar_hash_sri`.
    pub(crate) fn is_registered(&self, path: &str, nar_hash_sri: &str) -> Result<bool> {
        let expected = sri_to_db_hash(nar_hash_sri)?;
        let found: Option<String> = self
            .conn
            .query_row(
                "select hash from ValidPaths where path = ?1",
                params![path],
                |row| row.get(0),
            )
            .optional()
            .unwrap_or(None);
        Ok(found.as_deref() == Some(expected.as_str()))
    }
}

/// Register extracted payload entries. Idempotent, and refreshes the hash when
/// a path is re-extracted from a newer artifact.
pub fn register_paths(db_path: &Path, entries: &[&PayloadEntry]) -> Result<()> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating DB dir {}", parent.display()))?;
    }
    let mut conn = Connection::open(db_path)
        .with_context(|| format!("opening store DB {}", db_path.display()))?;
    conn.execute_batch("pragma foreign_keys = on;")?;
    conn.execute_batch(SCHEMA_SQL)?;

    let registration_time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let tx = conn.transaction()?;
    for entry in entries {
        let hash = sri_to_db_hash(&entry.nar_hash)
            .with_context(|| format!("processing nar hash for {}", entry.path))?;
        tx.execute(
            "insert into ValidPaths \
             (path, hash, registrationTime, deriver, narSize, ultimate, sigs, ca) \
             values (?1, ?2, ?3, null, ?4, null, null, null) \
             on conflict(path) do update set \
               hash = excluded.hash, \
               registrationTime = excluded.registrationTime, \
               narSize = excluded.narSize",
            params![entry.path, hash, registration_time, entry.nar_size as i64],
        )?;
    }
    // Second pass: references, now that every path has an id.
    for entry in entries {
        let referrer: Option<i64> = tx
            .query_row(
                "select id from ValidPaths where path = ?1",
                params![entry.path],
                |row| row.get(0),
            )
            .ok();
        let Some(referrer) = referrer else { continue };
        for reference in &entry.references {
            let reference_id: Option<i64> = tx
                .query_row(
                    "select id from ValidPaths where path = ?1",
                    params![reference],
                    |row| row.get(0),
                )
                .ok();
            if let Some(reference_id) = reference_id {
                tx.execute(
                    "insert or ignore into Refs (referrer, reference) values (?1, ?2)",
                    params![referrer, reference_id],
                )?;
            }
        }
    }
    tx.commit()?;

    // Nix reads the schema version from this file, not from the DB.
    let schema_file = db_path
        .parent()
        .context("DB path has no parent directory")?
        .join("schema");
    std::fs::write(&schema_file, SCHEMA_VERSION.to_string())
        .with_context(|| format!("writing schema file {}", schema_file.display()))?;

    Ok(())
}

/// Sanity check used by tests and diagnostics.
pub fn schema_file_matches(db_path: &Path) -> Result<bool> {
    let schema_file = db_path
        .parent()
        .context("DB path has no parent")?
        .join("schema");
    let content = match std::fs::read_to_string(&schema_file) {
        Ok(c) => c,
        Err(_) => bail!("schema file {} is missing", schema_file.display()),
    };
    Ok(content.trim() == SCHEMA_VERSION.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_sri() -> String {
        use base64::Engine as _;
        format!(
            "sha256-{}",
            base64::engine::general_purpose::STANDARD.encode([7u8; 32])
        )
    }

    fn entry(path: &str, references: &[&str]) -> PayloadEntry {
        PayloadEntry {
            path: path.to_string(),
            nar_hash: valid_sri(),
            nar_size: 123,
            member: format!("payload/{}.nar.zst", path.rsplit('/').next().unwrap()),
            references: references.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn registers_paths_refs_and_schema() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);
        let b = entry("/nix/store/bbb-b", &["/nix/store/aaa-a"]);

        register_paths(&db, &[&a, &b]).unwrap();

        let conn = Connection::open(&db).unwrap();
        let paths: i64 = conn
            .query_row("select count(*) from ValidPaths", [], |r| r.get(0))
            .unwrap();
        let refs: i64 = conn
            .query_row("select count(*) from Refs", [], |r| r.get(0))
            .unwrap();
        let hash: String = conn
            .query_row(
                "select hash from ValidPaths where path = ?1",
                params!["/nix/store/aaa-a"],
                |r| r.get(0),
            )
            .unwrap();

        assert_eq!(paths, 2);
        assert_eq!(refs, 1);
        assert!(hash.starts_with("sha256:"));
        assert!(schema_file_matches(&db).unwrap());
    }

    #[test]
    fn is_registered_requires_the_matching_hash() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);
        register_paths(&db, &[&a]).unwrap();
        let other = {
            use base64::Engine as _;
            format!(
                "sha256-{}",
                base64::engine::general_purpose::STANDARD.encode([3u8; 32])
            )
        };

        assert!(is_registered(&db, "/nix/store/aaa-a", &a.nar_hash).unwrap());
        assert!(!is_registered(&db, "/nix/store/aaa-a", &other).unwrap());
        assert!(!is_registered(&db, "/nix/store/bbb-b", &a.nar_hash).unwrap());
    }

    #[test]
    fn the_handle_answers_the_same_as_the_free_function() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);

        assert!(StoreDb::open(&db).unwrap().is_none(), "no DB yet");

        register_paths(&db, &[&a]).unwrap();
        let handle = StoreDb::open(&db)
            .unwrap()
            .expect("registration created it");
        let other = {
            use base64::Engine as _;
            format!(
                "sha256-{}",
                base64::engine::general_purpose::STANDARD.encode([3u8; 32])
            )
        };
        for (path, hash) in [
            ("/nix/store/aaa-a", a.nar_hash.as_str()),
            ("/nix/store/aaa-a", other.as_str()),
            ("/nix/store/bbb-b", a.nar_hash.as_str()),
        ] {
            assert_eq!(
                handle.is_registered(path, hash).unwrap(),
                is_registered(&db, path, hash).unwrap(),
                "{path} {hash}"
            );
        }
    }

    #[test]
    fn is_registered_is_false_without_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);
        assert!(!is_registered(&db, "/nix/store/aaa-a", &a.nar_hash).unwrap());
    }

    /// `.cargo/config.toml` builds SQLite without the parts the store never
    /// uses. A build that lost those flags works the same and is 430 KB
    /// larger, so only this notices.
    #[test]
    fn sqlite_is_built_without_what_the_store_never_uses() {
        let conn = Connection::open_in_memory().unwrap();
        let json = conn.query_row("select json('1')", [], |r| r.get::<_, String>(0));
        let fts5 = conn.execute_batch("create virtual table t using fts5(x)");

        assert!(json.is_err(), "SQLITE_OMIT_JSON is not in effect");
        assert!(fts5.is_err(), "SQLITE_ENABLE_FTS5 is still in effect");
    }

    #[test]
    fn register_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);
        register_paths(&db, &[&a]).unwrap();
        register_paths(&db, &[&a]).unwrap();
        let conn = Connection::open(&db).unwrap();
        let paths: i64 = conn
            .query_row("select count(*) from ValidPaths", [], |r| r.get(0))
            .unwrap();
        assert_eq!(paths, 1);
    }
}
