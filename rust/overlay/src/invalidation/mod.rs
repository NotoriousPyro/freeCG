// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Plan a bounded comparison of two pinned SQLite graphs.

use super::{check, storage};
use freecg_contracts::{Error, Id, Result};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;

/// All lists are sorted by ID and duplicate-free. Pass `before` and `after`
/// as the two ID inventories to the overlay differential comparison.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Frontier {
    pub affected: Vec<Id>,
    pub before: Vec<Id>,
    pub after: Vec<Id>,
}

/// Both connections must remain pinned to the corresponding reader views.
/// Supply exact nodes.file_path values, including both names of every rename.
/// Include resolver_paths for unchanged files with changed node data or
/// re-resolved links, including callers redirected to an unchanged target.
///
/// Use full inventories unless every changed node is covered and every
/// added, removed, reordered or modified edge has at least one covered
/// endpoint in the relevant snapshot. In particular, an incomplete resolver
/// change log or global reindex can invalidate links between untouched files.
/// This planner cannot detect omitted paths. It reads final edges only.
pub fn plan(
    original: &Connection,
    edited: &Connection,
    changed_paths: &[String],
    resolver_paths: &[String],
    cancel: &AtomicBool,
) -> Result<Frontier> {
    check(cancel)?;
    let paths: BTreeSet<_> = changed_paths.iter().chain(resolver_paths).collect();
    let mut seeds = BTreeSet::<Id>::new();
    for db in [original, edited] {
        let mut nodes = db
            .prepare("SELECT id FROM nodes WHERE file_path = ?1")
            .map_err(storage)?;
        for path in &paths {
            check(cancel)?;
            let mut rows = nodes.query([*path]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                check(cancel)?;
                seeds.insert(row.get(0).map_err(storage)?);
            }
        }
    }

    // Expand exactly one hop. Each changed edge affects both directional
    // lists, but the other links of its unchanged endpoint need no expansion.
    let mut affected = BTreeSet::<Id>::new();
    for db in [original, edited] {
        let mut links = db
            .prepare(
                "SELECT source FROM edges WHERE target = ?1
                 UNION ALL SELECT target FROM edges WHERE source = ?1",
            )
            .map_err(storage)?;
        for id in &seeds {
            check(cancel)?;
            let mut rows = links.query([id]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                check(cancel)?;
                affected.insert(row.get(0).map_err(storage)?);
            }
        }
    }
    affected.append(&mut seeds);

    // A caller can lose its last incident link and still exist on both sides.
    let exists = "SELECT 1 FROM nodes WHERE id = ?1";
    let mut old = original.prepare(exists).map_err(storage)?;
    let mut new = edited.prepare(exists).map_err(storage)?;
    let mut frontier = Frontier::default();
    for id in affected {
        check(cancel)?;
        let before = old.exists([&id]).map_err(storage)?;
        let after = new.exists([&id]).map_err(storage)?;
        if !before && !after {
            return Err(Error::Corrupt);
        }
        if before {
            frontier.before.push(id.clone());
        }
        if after {
            frontier.after.push(id.clone());
        }
        frontier.affected.push(id);
    }
    Ok(frontier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(data: &str) -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE nodes(id TEXT PRIMARY KEY, file_path TEXT NOT NULL);
             CREATE TABLE edges(source TEXT NOT NULL, target TEXT NOT NULL);
             INSERT INTO nodes VALUES ('a','caller'), ('b','lib'), ('c','other'), ('z','far');
             INSERT INTO edges VALUES ('z','a');",
        )
        .unwrap();
        db.execute_batch(data).unwrap();
        db.execute_batch("PRAGMA query_only = ON").unwrap();
        db
    }

    #[test]
    fn rename_and_addition_cover_both_directions_without_second_hop() {
        let old = graph(
            "INSERT INTO nodes VALUES ('removed','old'), ('same','old');
             INSERT INTO edges VALUES ('a','removed'), ('removed','b');",
        );
        let new = graph(
            "INSERT INTO nodes VALUES ('added','new'), ('same','new'), ('isolated','extra');
             INSERT INTO edges VALUES ('c','added'), ('added','b'), ('added','added');",
        );
        let paths = ["new", "old", "extra", "old"].map(String::from);
        let f = plan(&old, &new, &paths, &[], &AtomicBool::new(false)).unwrap();
        assert_eq!(
            f.affected,
            ["a", "added", "b", "c", "isolated", "removed", "same"]
        );
        assert_eq!(f.before, ["a", "b", "c", "removed", "same"]);
        assert_eq!(f.after, ["a", "added", "b", "c", "isolated", "same"]);
    }

    #[test]
    fn resolver_log_covers_links_between_untouched_files() {
        let old = graph("INSERT INTO edges VALUES ('c','b');");
        let new = graph("INSERT INTO edges VALUES ('c','a');");
        let cancel = AtomicBool::new(false);
        let f = plan(&old, &new, &[], &["other".into()], &cancel).unwrap();
        assert_eq!(f.affected, ["a", "b", "c"]);
        assert_eq!(f.before, f.affected);
        assert_eq!(f.after, f.affected);
        assert_eq!(
            plan(&old, &new, &[], &[], &cancel).unwrap(),
            Frontier::default()
        );
        assert!(matches!(
            plan(&old, &new, &[], &[], &AtomicBool::new(true)),
            Err(Error::Cancelled)
        ));
    }
}
