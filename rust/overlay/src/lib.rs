//! Full-inventory correctness oracle for private worktree deltas.
//! The host assigns a unique edited View and a fresh private path per generation.
//! Reader identities are authoritative. Never reuse a View for different content.
#![forbid(unsafe_code)]
#[cfg(feature = "native")]
pub mod catalog;
#[cfg(feature = "native")]
pub mod checkout;
pub mod invalidation;
#[cfg(feature = "native")]
mod projection;

use freecg_contracts::{Direction, Edge, Error, Id, Node, Reader, Result, View, VERSION};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Stats {
    pub nodes: usize,
    pub tombstones: usize,
    /// Number of replaced (ID, direction) lists, including empty lists.
    pub adjacency: usize,
}

fn storage(e: impl std::fmt::Display) -> Error {
    Error::Storage(e.to_string())
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn key(view: &View) -> String {
    serde_json::json!([view.repository, view.generation]).to_string()
}

fn side(direction: Direction) -> i32 {
    match direction {
        Direction::Incoming => 1,
        Direction::Outgoing => 2,
    }
}

// Tuples preserve optional fields and opaque JSON strings verbatim.
type NodeData = (String, String, String, u32, u32, String);
type EdgeData = (
    String,
    String,
    String,
    Option<u32>,
    Option<u32>,
    Option<String>,
    Option<String>,
);

/// Creates a new file exclusively. Publish its path only after success.
/// On failure the host may discard the unpublished file. Existing files
/// (including the base) are never opened for writing.
pub fn derive(
    path: impl AsRef<Path>,
    base: &dyn Reader,
    edited: &dyn Reader,
    base_ids: &[Id],
    edited_ids: &[Id],
    cancel: &AtomicBool,
) -> Result<Stats> {
    check(cancel)?;
    if base.view() == edited.view() {
        return Err(Error::WrongView);
    }
    let path = path.as_ref();
    std::fs::File::create_new(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            Error::Conflict
        } else {
            storage(e)
        }
    })?;
    let mut db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(storage)?;
    write_delta(&mut db, base, edited, base_ids, edited_ids, cancel)
}

fn write_delta(
    db: &mut Connection,
    base: &dyn Reader,
    edited: &dyn Reader,
    base_ids: &[Id],
    edited_ids: &[Id],
    cancel: &AtomicBool,
) -> Result<Stats> {
    let tx = db.transaction().map_err(storage)?;
    let stats = populate(&tx, base, edited, base_ids, edited_ids, cancel)?;
    tx.commit().map_err(storage)?;
    Ok(stats)
}

fn populate(
    tx: &rusqlite::Transaction<'_>,
    base: &dyn Reader,
    edited: &dyn Reader,
    base_ids: &[Id],
    edited_ids: &[Id],
    cancel: &AtomicBool,
) -> Result<Stats> {
    let before: BTreeSet<_> = base_ids.iter().collect();
    let after: BTreeSet<_> = edited_ids.iter().collect();
    let ids: Vec<_> = before.union(&after).copied().cloned().collect();
    tx.execute_batch(
        "CREATE TABLE manifest(version INTEGER NOT NULL, base TEXT NOT NULL, edited TEXT NOT NULL);
         CREATE TABLE delta(id TEXT NOT NULL, slot INTEGER NOT NULL, value TEXT NOT NULL,
                            PRIMARY KEY(id, slot)) WITHOUT ROWID;",
    )
    .map_err(storage)?;
    tx.execute(
        "INSERT INTO manifest VALUES(?,?,?)",
        params![VERSION, key(base.view()), key(edited.view())],
    )
    .map_err(storage)?;
    let mut insert = tx
        .prepare("INSERT INTO delta VALUES(?,?,?)")
        .map_err(storage)?;
    let mut stats = Stats::default();
    for batch in ids.chunks(256) {
        check(cancel)?;
        let old = base.nodes(batch, cancel)?;
        let new = edited.nodes(batch, cancel)?;
        if old.len() != batch.len() || new.len() != batch.len() {
            return Err(Error::Corrupt);
        }
        for ((id, a), b) in batch.iter().zip(old).zip(new) {
            check(cancel)?;
            if a.as_ref().map(|n| &n.id) != before.get(id).copied()
                || b.as_ref().map(|n| &n.id) != after.get(id).copied()
            {
                return Err(Error::Corrupt);
            }
            if a == b {
                continue;
            }
            if b.is_some() {
                stats.nodes += 1;
            } else {
                stats.tombstones += 1;
            }
            let data = b.map(|n| (n.kind, n.name, n.file, n.line, n.column, n.attributes));
            insert
                .execute(params![
                    id,
                    0,
                    serde_json::to_string(&data).map_err(storage)?
                ])
                .map_err(storage)?;
        }
        // Compare independent ordered lists even when both endpoint nodes
        // are identical. A stored [] overrides all inherited edges.
        for direction in [Direction::Incoming, Direction::Outgoing] {
            check(cancel)?;
            let old = base.edges(batch, direction, cancel)?;
            let new = edited.edges(batch, direction, cancel)?;
            if old.len() != batch.len() || new.len() != batch.len() {
                return Err(Error::Corrupt);
            }
            for ((id, a), b) in batch.iter().zip(old).zip(new) {
                check(cancel)?;
                if a == b {
                    continue;
                }
                let data: Vec<EdgeData> = b
                    .into_iter()
                    .map(|e| {
                        (
                            e.source,
                            e.target,
                            e.kind,
                            e.line,
                            e.column,
                            e.metadata,
                            e.provenance,
                        )
                    })
                    .collect();
                insert
                    .execute(params![
                        id,
                        side(direction),
                        serde_json::to_string(&data).map_err(storage)?
                    ])
                    .map_err(storage)?;
                stats.adjacency += 1;
            }
        }
    }
    drop(insert);
    check(cancel)?;
    Ok(stats)
}

pub struct OverlayReader<'a> {
    base: Arc<dyn Reader + 'a>,
    view: View,
    db: Mutex<Connection>,
}

impl<'a> OverlayReader<'a> {
    pub fn open(path: impl AsRef<Path>, base: &'a dyn Reader, expected: &View) -> Result<Self> {
        let db =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
        Self::pin(db, Arc::new(base), expected)
    }

    fn pin(db: Connection, base: Arc<dyn Reader + 'a>, expected: &View) -> Result<Self> {
        db.execute_batch("PRAGMA query_only=ON; BEGIN")
            .map_err(storage)?;
        let (version, original, edited): (u32, String, String) = db
            .query_row(
                "SELECT version,base,edited FROM manifest WHERE (SELECT count(*) FROM manifest)=1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(storage)?;
        if version != VERSION {
            return Err(Error::Unsupported);
        }
        if expected == base.view() || original != key(base.view()) || edited != key(expected) {
            return Err(Error::WrongView);
        }
        Ok(Self {
            base,
            view: expected.clone(),
            db: Mutex::new(db),
        })
    }

    fn read<T>(
        &self,
        ids: &[Id],
        slot: i32,
        cancel: &AtomicBool,
        decode: impl Fn(&Id, &str) -> Result<T>,
        fallback: impl FnOnce(&[Id]) -> Result<Vec<T>>,
    ) -> Result<Vec<T>> {
        check(cancel)?;
        let mut rows = Vec::with_capacity(ids.len());
        let mut missing = Vec::new();
        {
            let db = self.db.lock().map_err(storage)?;
            let mut query = db
                .prepare_cached("SELECT value FROM delta WHERE id=? AND slot=?")
                .map_err(storage)?;
            for id in ids {
                check(cancel)?;
                let value: Option<String> = query
                    .query_row(params![id, slot], |row| row.get(0))
                    .optional()
                    .map_err(storage)?;
                rows.push(match value {
                    Some(data) => Some(decode(id, &data)?),
                    None => {
                        missing.push(id.clone());
                        None
                    }
                });
            }
        }
        check(cancel)?;
        let inherited = if missing.is_empty() {
            Vec::new()
        } else {
            fallback(&missing)?
        };
        if inherited.len() != missing.len() {
            return Err(Error::Corrupt);
        }
        let mut inherited = inherited.into_iter();
        rows.into_iter()
            .map(|row| {
                check(cancel)?;
                row.or_else(|| inherited.next()).ok_or(Error::Corrupt)
            })
            .collect()
    }
}

impl Reader for OverlayReader<'_> {
    fn view(&self) -> &View {
        &self.view
    }

    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.read(
            ids,
            0,
            cancel,
            |id, data| {
                let node: Option<NodeData> =
                    serde_json::from_str(data).map_err(|_| Error::Corrupt)?;
                Ok(
                    node.map(|(kind, name, file, line, column, attributes)| Node {
                        id: id.clone(),
                        kind,
                        name,
                        file,
                        line,
                        column,
                        attributes,
                    }),
                )
            },
            |rest| self.base.nodes(rest, cancel),
        )
    }

    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        self.read(
            ids,
            side(direction),
            cancel,
            |id, data| {
                let edges: Vec<EdgeData> =
                    serde_json::from_str(data).map_err(|_| Error::Corrupt)?;
                edges
                    .into_iter()
                    .map(
                        |(source, target, kind, line, column, metadata, provenance)| {
                            let edge = Edge {
                                source,
                                target,
                                kind,
                                line,
                                column,
                                metadata,
                                provenance,
                            };
                            if direction.endpoints(&edge).0 != id.as_str() {
                                return Err(Error::Corrupt);
                            }
                            Ok(edge)
                        },
                    )
                    .collect()
            },
            |rest| self.base.edges(rest, direction, cancel),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Graph(View, Vec<Node>, Vec<Edge>);

    impl Graph {
        fn new(generation: u64, names: &[&str], targets: &[&str]) -> Self {
            Self(
                View {
                    repository: "repo".into(),
                    generation,
                },
                names
                    .iter()
                    .map(|id| Node {
                        id: id.to_string(),
                        name: id.to_string(),
                        kind: "function".into(),
                        file: "example.rs".into(),
                        line: 7,
                        column: 2,
                        attributes: "{}".into(),
                    })
                    .collect(),
                targets
                    .iter()
                    .map(|target| Edge {
                        source: "caller".into(),
                        target: target.to_string(),
                        kind: "calls".into(),
                        line: Some(3),
                        column: None,
                        metadata: Some("{}".into()),
                        provenance: None,
                    })
                    .collect(),
            )
        }

        fn ids(&self) -> Vec<Id> {
            self.1.iter().map(|n| n.id.clone()).collect()
        }
    }

    impl Reader for Graph {
        fn view(&self) -> &View {
            &self.0
        }
        fn nodes(&self, ids: &[Id], _: &AtomicBool) -> Result<Vec<Option<Node>>> {
            Ok(ids
                .iter()
                .map(|id| self.1.iter().find(|n| n.id == *id).cloned())
                .collect())
        }
        fn edges(&self, ids: &[Id], d: Direction, _: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
            Ok(ids
                .iter()
                .map(|id| {
                    self.2
                        .iter()
                        .filter(|e| d.endpoints(e).0 == id.as_str())
                        .cloned()
                        .collect()
                })
                .collect())
        }
    }

    fn build(base: &Graph, edited: &Graph) -> (Connection, Stats) {
        let mut db = Connection::open_in_memory().unwrap();
        let stats = write_delta(
            &mut db,
            base,
            edited,
            &base.ids(),
            &edited.ids(),
            &AtomicBool::new(false),
        )
        .unwrap();
        (db, stats)
    }

    #[test]
    fn private_deltas_match_edited_readers_in_both_directions() {
        let base = Graph::new(1, &["caller", "gone", "keep"], &["gone", "keep"]);
        let mut edited = Graph::new(2, &["caller", "keep", "new"], &["keep", "new", "new"]);
        edited.1[1].line += 1;
        let other = Graph::new(3, &["caller", "gone", "keep"], &[]);
        let (db, stats) = build(&base, &edited);
        assert_eq!(
            stats,
            Stats {
                nodes: 2,
                tombstones: 1,
                adjacency: 3
            }
        );
        let first = OverlayReader::pin(db, Arc::new(&base), edited.view()).unwrap();
        let (db, stats) = build(&base, &other);
        assert_eq!(
            stats,
            Stats {
                nodes: 0,
                tombstones: 0,
                adjacency: 3
            }
        );
        let second = OverlayReader::pin(db, Arc::new(&base), other.view()).unwrap();
        let ids = ["gone", "caller", "missing", "caller", "keep", "new", "gone"].map(String::from);
        let cancel = AtomicBool::new(false);
        for (reader, expected) in [(&first, &edited), (&second, &other)] {
            assert_eq!(reader.view(), expected.view());
            assert_eq!(reader.nodes(&ids, &cancel), expected.nodes(&ids, &cancel));
            for d in [Direction::Outgoing, Direction::Incoming] {
                assert_eq!(
                    reader.edges(&ids, d, &cancel),
                    expected.edges(&ids, d, &cancel)
                );
            }
        }
        assert_eq!(
            base.edges(&ids, Direction::Outgoing, &cancel).unwrap()[1].len(),
            2
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(first.nodes(&ids, &cancel), Err(Error::Cancelled));
        assert_eq!(
            second.edges(&[], Direction::Incoming, &cancel),
            Err(Error::Cancelled)
        );
    }

    #[test]
    fn reject_stale_base_wrong_overlay_and_inconsistent_inventory() {
        let base = Graph::new(1, &["caller"], &[]);
        let edited = Graph::new(u64::MAX, &["caller"], &[]);
        let wrong = Graph::new(3, &["caller"], &[]);
        let (db, stats) = build(&base, &edited);
        assert_eq!(stats, Stats::default());
        assert!(matches!(
            OverlayReader::pin(db, Arc::new(&wrong), edited.view()),
            Err(Error::WrongView)
        ));
        assert!(matches!(
            OverlayReader::pin(build(&base, &edited).0, Arc::new(&base), wrong.view()),
            Err(Error::WrongView)
        ));
        let mut db = Connection::open_in_memory().unwrap();
        assert_eq!(
            write_delta(
                &mut db,
                &base,
                &edited,
                &base.ids(),
                &[],
                &AtomicBool::new(false)
            ),
            Err(Error::Corrupt)
        );
    }
}
