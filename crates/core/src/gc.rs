//! Garbage collection over the private store.
//!
//! Liveness is the transitive closure of all installed apps' GC roots.
//! Unreachable paths older than the configured age are deleted. Nix keeps
//! creation time in `ValidPaths.registrationTime`, which we use as the age
//! proxy for orphaned paths.

use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

#[derive(Debug, Default)]
pub struct GcPlan {
    pub live: BTreeSet<String>,
    pub delete: Vec<String>,
}

pub fn plan(
    db_path: &Path,
    roots: &BTreeSet<String>,
    max_age_days: u64,
    now: i64,
) -> Result<GcPlan> {
    let conn = Connection::open(db_path)
        .with_context(|| format!("opening store DB {}", db_path.display()))?;

    // Referrer -> references adjacency.
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    {
        let mut stmt = conn.prepare(
            "select v.path, r.path from Refs \
             join ValidPaths v on Refs.referrer = v.id \
             join ValidPaths r on Refs.reference = r.id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (referrer, reference) = row?;
            edges.entry(referrer).or_default().push(reference);
        }
    }

    // Transitive closure of the roots.
    let mut live: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = roots.iter().cloned().collect();
    while let Some(path) = queue.pop_front() {
        if !live.insert(path.clone()) {
            continue;
        }
        if let Some(references) = edges.get(&path) {
            for reference in references {
                if !live.contains(reference) {
                    queue.push_back(reference.clone());
                }
            }
        }
    }

    let cutoff = now.saturating_sub((max_age_days as i64).saturating_mul(86_400));
    let mut delete = Vec::new();
    {
        let mut stmt = conn.prepare("select path, registrationTime from ValidPaths")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (path, registration_time) = row?;
            if !live.contains(&path) && registration_time < cutoff {
                delete.push(path);
            }
        }
    }
    delete.sort();

    Ok(GcPlan { live, delete })
}

/// Delete planned paths from disk and DB. Returns the number of paths removed.
pub fn apply(db_path: &Path, store: &Path, plan: &GcPlan) -> Result<u64> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch("pragma foreign_keys = on;")?;

    let mut removed = 0;
    for path in &plan.delete {
        let base = path.rsplit('/').next().unwrap_or(path.as_str());
        let target = store.join(base);
        if crate::store::path_exists(&target) {
            remove_any(&target)
                .with_context(|| format!("removing store path {}", target.display()))?;
        }
        // Remove edges first so the `on delete restrict` FK cannot block us.
        conn.execute(
            "delete from Refs where referrer in (select id from ValidPaths where path = ?1) \
             or reference in (select id from ValidPaths where path = ?1)",
            params![path],
        )?;
        removed += conn.execute("delete from ValidPaths where path = ?1", params![path])? as u64;
    }
    Ok(removed)
}

fn remove_any(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::PayloadEntry;

    fn sri() -> String {
        use base64::Engine as _;
        format!(
            "sha256-{}",
            base64::engine::general_purpose::STANDARD.encode([1u8; 32])
        )
    }

    fn entry(path: &str, refs: &[&str]) -> PayloadEntry {
        PayloadEntry {
            path: path.to_string(),
            nar_hash: sri(),
            nar_size: 0,
            member: String::new(),
            references: refs.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn deletes_only_old_unreachable_paths() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let a = entry("/nix/store/aaa-a", &[]);
        let b = entry("/nix/store/bbb-b", &["/nix/store/aaa-a"]);
        let c = entry("/nix/store/ccc-c", &[]);
        crate::db::register_paths(&db, &[&a, &b, &c]).unwrap();

        // a and b are old, c is fresh.
        let now = 10_000_000i64;
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute(
                "update ValidPaths set registrationTime = ?1 where path in (?2, ?3)",
                params![now - 100 * 86_400, "/nix/store/aaa-a", "/nix/store/bbb-b"],
            )
            .unwrap();
            conn.execute(
                "update ValidPaths set registrationTime = ?1 where path = ?2",
                params![now, "/nix/store/ccc-c"],
            )
            .unwrap();
        }

        // Root is only a; b is its (unreachable-but-referenced?) -- actually b
        // references a, so b is a referrer, not reachable from a.
        let mut roots = BTreeSet::new();
        roots.insert("/nix/store/aaa-a".to_string());

        let plan = plan(&db, &roots, 30, now).unwrap();
        assert!(plan.live.contains("/nix/store/aaa-a"));
        assert_eq!(plan.delete, vec!["/nix/store/bbb-b".to_string()]);
    }

    #[test]
    fn apply_removes_files_and_rows() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("db/db.sqlite");
        let store = dir.path().join("store");
        let base = "zzz-old-1.0";
        std::fs::create_dir_all(store.join(base)).unwrap();

        let e = entry(&format!("/nix/store/{base}"), &[]);
        crate::db::register_paths(&db, &[&e]).unwrap();

        let now = 10_000_000i64;
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute(
                "update ValidPaths set registrationTime = ?1",
                params![now - 100 * 86_400],
            )
            .unwrap();
        }

        let plan = plan(&db, &BTreeSet::new(), 30, now).unwrap();
        assert_eq!(plan.delete.len(), 1);
        let removed = apply(&db, &store, &plan).unwrap();
        assert_eq!(removed, 1);
        assert!(!store.join(base).exists());

        let conn = Connection::open(&db).unwrap();
        let count: i64 = conn
            .query_row("select count(*) from ValidPaths", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }
}
