// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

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
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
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
    let known = Digests::new(base, base_ids, cancel)?;
    let stats = populate(&tx, base.view(), &known, edited, edited_ids, cancel)?;
    tx.commit().map_err(storage)?;
    Ok(stats)
}

type Digest128 = [u8; 16];

/// The node that `node_text` wrote, or `None` for a removed one.
fn node_of(id: &str, text: &str) -> Result<Option<Node>> {
    let node: Option<NodeData> = serde_json::from_str(text).map_err(|_| Error::Corrupt)?;
    Ok(
        node.map(|(kind, name, file, line, column, attributes)| Node {
            id: id.into(),
            kind,
            name,
            file,
            line,
            column,
            attributes,
        }),
    )
}

/// Digests of a graph's nodes and of its incoming and outgoing edge lists.
#[derive(Default)]
struct Digests(HashMap<Id, [Digest128; 3]>);

fn node_text(n: Option<Node>) -> Result<String> {
    let data: Option<NodeData> =
        n.map(|n| (n.kind, n.name, n.file, n.line, n.column, n.attributes));
    serde_json::to_string(&data).map_err(storage)
}

/// The links that `edge_text` wrote.
fn edges_of(text: &str) -> Result<Vec<Edge>> {
    let edges: Vec<EdgeData> = serde_json::from_str(text).map_err(|_| Error::Corrupt)?;
    let edge = |(source, target, kind, line, column, metadata, provenance)| Edge {
        source,
        target,
        kind,
        line,
        column,
        metadata,
        provenance,
    };
    Ok(edges.into_iter().map(edge).collect())
}

fn edge_text(edges: Vec<Edge>) -> Result<String> {
    let data: Vec<EdgeData> = edges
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
    serde_json::to_string(&data).map_err(storage)
}

fn digest(text: &str) -> Digest128 {
    let mut out = Digest128::default();
    out.copy_from_slice(&Sha256::digest(text)[..16]);
    out
}

/// Stored form of a batch: per ID its node, incoming and outgoing lists.
fn texts(
    graph: &dyn Reader,
    batch: &[Id],
    present: impl Fn(&Id) -> bool,
    cancel: &AtomicBool,
) -> Result<Vec<[String; 3]>> {
    check(cancel)?;
    let nodes = graph.nodes(batch, cancel)?;
    let incoming = graph.edges(batch, Direction::Incoming, cancel)?;
    let outgoing = graph.edges(batch, Direction::Outgoing, cancel)?;
    if [nodes.len(), incoming.len(), outgoing.len()] != [batch.len(); 3] {
        return Err(Error::Corrupt);
    }
    let lists = incoming.into_iter().zip(outgoing);
    batch
        .iter()
        .zip(nodes)
        .zip(lists)
        .map(|((id, node), (incoming, outgoing))| {
            check(cancel)?;
            if node.as_ref().map(|n| &n.id) != present(id).then_some(id) {
                return Err(Error::Corrupt);
            }
            Ok([node_text(node)?, edge_text(incoming)?, edge_text(outgoing)?])
        })
        .collect()
}

impl Digests {
    fn new(base: &dyn Reader, ids: &[Id], cancel: &AtomicBool) -> Result<Self> {
        let mut out = HashMap::with_capacity(ids.len());
        for batch in ids.chunks(256) {
            for (id, slots) in batch.iter().zip(texts(base, batch, |_| true, cancel)?) {
                out.insert(id.clone(), slots.map(|text| digest(&text)));
            }
        }
        Ok(Self(out))
    }
}

const DELTA: &str = "CREATE TABLE delta(id TEXT NOT NULL, slot INTEGER NOT NULL, value TEXT NOT NULL, PRIMARY KEY(id, slot)) WITHOUT ROWID";

/// Digests of the rows of an earlier view.
fn stored(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<HashMap<(Id, usize), Digest128>> {
    let schema: Option<String> = tx
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='delta'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if schema.as_deref() != Some(DELTA) {
        return Ok(HashMap::new());
    }
    let mut stmt = tx.prepare("SELECT id,slot,value FROM delta")?;
    let row = |r: &rusqlite::Row<'_>| {
        let text = r.get_ref(2)?.as_str()?;
        Ok(((r.get(0)?, r.get(1)?), digest(text)))
    };
    let rows = stmt.query_map([], row)?;
    rows.collect()
}

/// Bind a private database to its two views. Another edit or commit changes few
/// rows, so the present ones stay. Returns their digests.
fn bind(
    tx: &rusqlite::Transaction<'_>,
    base: &View,
    edited: &View,
) -> Result<HashMap<(Id, usize), Digest128>> {
    let old = stored(tx).unwrap_or_default();
    if old.is_empty() {
        tx.execute_batch(&format!("DROP TABLE IF EXISTS delta; {DELTA}"))
            .map_err(storage)?;
    }
    tx.execute_batch(
        "DROP TABLE IF EXISTS manifest;
         CREATE TABLE manifest(version INTEGER NOT NULL, base TEXT NOT NULL, edited TEXT NOT NULL);",
    )
    .map_err(storage)?;
    tx.execute(
        "INSERT INTO manifest VALUES(?,?,?)",
        params![VERSION, key(base), key(edited)],
    )
    .map_err(storage)?;
    Ok(old)
}

/// Remove rows of an earlier view that this one does not have.
fn remove(tx: &rusqlite::Transaction<'_>, old: HashMap<(Id, usize), Digest128>) -> Result<()> {
    for (id, slot) in old.into_keys() {
        tx.prepare_cached("DELETE FROM delta WHERE id=? AND slot=?")
            .and_then(|mut stmt| stmt.execute(params![id, slot]))
            .map_err(storage)?;
    }
    Ok(())
}

fn populate(
    tx: &rusqlite::Transaction<'_>,
    base: &View,
    known: &Digests,
    edited: &dyn Reader,
    edited_ids: &[Id],
    cancel: &AtomicBool,
) -> Result<Stats> {
    let after: BTreeSet<_> = edited_ids.iter().collect();
    let ids: Vec<Id> = known
        .0
        .keys()
        .chain(edited_ids)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .cloned()
        .collect();
    let mut old = bind(tx, base, edited.view())?;
    let mut insert = tx
        .prepare("INSERT OR REPLACE INTO delta VALUES(?,?,?)")
        .map_err(storage)?;
    let absent = [digest("null"), digest("[]"), digest("[]")];
    let mut stats = Stats::default();
    for batch in ids.chunks(256) {
        let new = texts(edited, batch, |id| after.contains(id), cancel)?;
        // Compare independent ordered lists even when both endpoint nodes
        // are identical. A stored [] overrides all inherited edges.
        for (id, slots) in batch.iter().zip(new) {
            let base = known.0.get(id).unwrap_or(&absent);
            for (slot, (text, base)) in slots.iter().zip(base).enumerate() {
                let new = digest(text);
                if new == *base {
                    continue;
                }
                match (slot, text.as_str()) {
                    (0, "null") => stats.tombstones += 1,
                    (0, _) => stats.nodes += 1,
                    _ => stats.adjacency += 1,
                }
                if old.remove(&(id.clone(), slot)) != Some(new) {
                    insert.execute(params![id, slot, text]).map_err(storage)?;
                }
            }
        }
    }
    drop(insert);
    remove(tx, old)?;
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
            |id, data| node_of(id, data),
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
