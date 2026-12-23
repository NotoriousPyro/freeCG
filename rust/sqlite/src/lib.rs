// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Read-only adapter for freeCG and TypeScript graph databases, and bounded Reader consumers.
pub mod layout;
mod search;
use freecg_contracts::{Direction, Edge, Error, Id, Node, Reader, Result, View, LAYOUT};
use rusqlite::{Connection, OpenFlags, Row};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

pub struct SqliteReader {
    db: Mutex<Connection>,
    view: View,
    layout: Layout,
}

#[derive(Clone, Copy)]
enum Layout {
    /// The tables of the TypeScript reference.
    Reference,
    /// See [`layout`].
    Compact,
}

/// From so many nodes on, several threads scan them, and how many.
const MANY: i64 = 65_536;
const SCANS: usize = 8;

fn storage(e: rusqlite::Error) -> Error {
    Error::Storage(e.to_string())
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

// json_each preserves repeated slots. Keep the input as the outer loop so
// SQLite probes the primary key or directional index once per input.
const NODES: &str = "SELECT i.key,n.id,n.kind,n.name,n.file_path,n.start_line,n.start_column,
    json_object('qualified_name',n.qualified_name,'language',n.language,
        'end_line',n.end_line,'end_column',n.end_column,'docstring',n.docstring,
        'signature',n.signature,'visibility',n.visibility,'is_exported',n.is_exported,
        'is_async',n.is_async,'is_static',n.is_static,'is_abstract',n.is_abstract,
        'decorators',n.decorators,'type_parameters',n.type_parameters,'return_type',n.return_type)
    FROM json_each(?1) i CROSS JOIN nodes n ON n.id=i.value";

fn edge_query(layout: Layout, direction: Direction) -> &'static str {
    match (layout, direction) {
        (Layout::Compact, Direction::Incoming) => "SELECT i.key,s.id,t.id,k.kind,l.line,l.col,k.metadata,k.provenance
            FROM json_each(?1) i CROSS JOIN nodes t ON t.id=i.value
            CROSS JOIN links l INDEXED BY links_target ON l.target=t.rowid
            CROSS JOIN labels k ON k.number=l.label CROSS JOIN nodes s ON s.rowid=l.source",
        (Layout::Compact, Direction::Outgoing) => "SELECT i.key,s.id,t.id,k.kind,l.line,l.col,k.metadata,k.provenance
            FROM json_each(?1) i CROSS JOIN nodes s ON s.id=i.value
            CROSS JOIN links l ON l.source=s.rowid
            CROSS JOIN labels k ON k.number=l.label CROSS JOIN nodes t ON t.rowid=l.target",
        (Layout::Reference, Direction::Incoming) => "SELECT i.key,e.source,e.target,e.kind,e.line,e.col,e.metadata,e.provenance
            FROM json_each(?1) i CROSS JOIN edges e INDEXED BY idx_edges_target_kind ON e.target=i.value",
        (Layout::Reference, Direction::Outgoing) => "SELECT i.key,e.source,e.target,e.kind,e.line,e.col,e.metadata,e.provenance
            FROM json_each(?1) i CROSS JOIN edges e INDEXED BY idx_edges_source_kind ON e.source=i.value",
    }
}

impl SqliteReader {
    /// The host supplies the identity of this database. The legacy schema
    /// does not store a FreeCG repository or generation.
    pub fn open(path: impl AsRef<Path>, view: View) -> Result<Self> {
        let db =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
        Self::pin(db, view)
    }

    fn pin(db: Connection, view: View) -> Result<Self> {
        db.execute_batch("PRAGMA query_only=ON; BEGIN")
            .map_err(storage)?;
        // BEGIN alone does not acquire a snapshot. Read before returning.
        let version: Option<i64> = db
            .query_row("SELECT max(version) FROM schema_versions", [], |r| r.get(0))
            .map_err(storage)?;
        let layout = match version {
            Some(1 | 10) => Layout::Reference,
            Some(LAYOUT) => Layout::Compact,
            _ => return Err(Error::Unsupported),
        };
        for sql in [
            NODES,
            edge_query(layout, Direction::Incoming),
            edge_query(layout, Direction::Outgoing),
        ] {
            db.prepare(sql).map_err(storage)?;
        }
        Ok(Self {
            db: Mutex::new(db),
            view,
            layout,
        })
    }

    /// Names of the tables with one row for each edge and each unresolved
    /// reference. Only for counting, since the columns differ.
    pub fn tables(&self) -> [&'static str; 2] {
        match self.layout {
            Layout::Compact => ["links", "refs"],
            Layout::Reference => ["edges", "unresolved_refs"],
        }
    }

    /// The number of edges from these nodes. `ids` is a JSON list.
    pub fn count_outgoing(&self, ids: &str) -> Result<usize> {
        let sql = match self.layout {
            Layout::Compact => {
                "SELECT count(*) FROM json_each(?) i CROSS JOIN nodes s ON s.id=i.value
                CROSS JOIN links l ON l.source=s.rowid"
            }
            Layout::Reference => {
                "SELECT count(*) FROM json_each(?) i CROSS JOIN edges e ON e.source=i.value"
            }
        };
        self.query(|db| db.query_row(sql, [ids], |r| r.get(0)))
    }

    /// SQL for every edge: the rowids of both nodes, kind, line, column, metadata
    /// and provenance. A rowid is null if the node is missing.
    pub fn all_edges(&self) -> &'static str {
        match self.layout {
            Layout::Compact => {
                "SELECT l.source,l.target,k.kind,l.line,l.col,k.metadata,k.provenance
                FROM links l CROSS JOIN labels k ON k.number=l.label"
            }
            Layout::Reference => {
                "SELECT s.rowid,t.rowid,e.kind,e.line,e.col,e.metadata,e.provenance
                FROM edges e LEFT JOIN nodes s ON s.id=e.source LEFT JOIN nodes t ON t.id=e.target"
            }
        }
    }

    /// As `all_edges`, for the edges from the nodes of a range of rowids, so that
    /// `scan` can read them in parts. `None` if the parts would miss an edge.
    pub fn edges_from(&self) -> Result<Option<&'static str>> {
        if !matches!(self.layout, Layout::Compact) {
            return Ok(None);
        }
        let inside: bool = self.query(|db| {
            let sql = "SELECT coalesce((SELECT min(source) FROM links),0)>=0
                AND coalesce((SELECT max(source) FROM links),0)
                    <=coalesce((SELECT max(rowid) FROM nodes),0)";
            db.query_row(sql, [], |r| r.get(0))
        })?;
        Ok(inside.then_some(
            "SELECT l.source,l.target,k.kind,l.line,l.col,k.metadata,k.provenance
            FROM links l CROSS JOIN labels k ON k.number=l.label
            WHERE l.source BETWEEN ? AND ?",
        ))
    }

    /// Read compiler evidence from the same pinned transaction as normal queries.
    /// An edited endpoint invalidates its caller's compiler partition.
    pub fn compiler_partition(
        &self,
        changed: &std::collections::BTreeSet<String>,
        cancel: &AtomicBool,
    ) -> Result<(HashSet<String>, Vec<Edge>)> {
        check(cancel)?;
        let db = self.db.lock().map_err(|_| Error::Corrupt)?;
        let mut covered = HashSet::new();
        let mut stmt = db
            .prepare("SELECT path FROM files WHERE scip_doc_hash IS NOT NULL AND scip_doc_hash<>''")
            .map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let path: String = row.get(0).map_err(storage)?;
            if !changed.contains(&path) {
                covered.insert(path);
            }
        }
        if covered.is_empty() {
            return Ok((covered, vec![]));
        }
        let mut stmt=db.prepare("SELECT s.file_path,t.file_path,e.source,e.target,e.kind,e.line,e.col,e.metadata
            FROM edges e JOIN nodes s ON s.id=e.source JOIN nodes t ON t.id=e.target WHERE e.provenance='scip'").map_err(storage)?;
        let mut rows = stmt.query([]).map_err(storage)?;
        let mut links = Vec::new();
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            let path: String = row.get(0).map_err(storage)?;
            let target: String = row.get(1).map_err(storage)?;
            if changed.contains(&target) {
                covered.remove(&path);
            }
            if covered.contains(&path) {
                links.push((
                    path,
                    Edge {
                        source: row.get(2).map_err(storage)?,
                        target: row.get(3).map_err(storage)?,
                        kind: row.get(4).map_err(storage)?,
                        line: row.get(5).map_err(storage)?,
                        column: row.get(6).map_err(storage)?,
                        metadata: row.get(7).map_err(storage)?,
                        provenance: Some("scip".into()),
                    },
                ));
            }
        }
        let edges = links
            .into_iter()
            .filter_map(|(p, e)| covered.contains(&p).then_some(e))
            .collect();
        Ok((covered, edges))
    }

    fn batch<T: Default>(
        &self,
        ids: &[Id],
        sql: &str,
        cancel: &AtomicBool,
        decode: impl Fn(&Row<'_>, &mut T) -> rusqlite::Result<()>,
    ) -> Result<Vec<T>> {
        check(cancel)?;
        let db = self
            .db
            .lock()
            .map_err(|_| Error::Storage("reader lock poisoned".into()))?;
        let mut stmt = db.prepare_cached(sql).map_err(storage)?;
        let mut slots = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(512) {
            check(cancel)?;
            let offset = slots.len();
            slots.resize_with(offset + chunk.len(), T::default);
            let input = serde_json::to_string(chunk).map_err(|_| Error::Corrupt)?;
            let mut rows = stmt.query([input]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                check(cancel)?;
                let index: usize = row.get(0).map_err(storage)?;
                decode(row, &mut slots[offset + index]).map_err(|_| Error::Corrupt)?;
            }
        }
        check(cancel)?;
        Ok(slots)
    }

    /// Run read-only SQL against the pinned snapshot. For catalog queries that
    /// the `Reader` contract does not cover.
    pub fn query<T>(&self, run: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let db = self
            .db
            .lock()
            .map_err(|_| Error::Storage("reader lock poisoned".into()))?;
        run(&db).map_err(storage)
    }

    /// Run a scan of all nodes in parts by rowid, several at once if they are many.
    /// The results have the order of the parts.
    pub fn scan<T: Send>(
        &self,
        run: impl Fn(&Connection, RangeInclusive<i64>) -> rusqlite::Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let (last, path) = self.query(|db| {
            let last = db.query_row("SELECT coalesce(max(rowid),0) FROM nodes", [], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok((last, db.path().map(str::to_owned)))
        })?;
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(SCANS));
        let path = path.filter(|path| last >= MANY && threads > 1 && !path.is_empty());
        let Some(path) = path else {
            return Ok(vec![self.query(|db| run(db, i64::MIN..=i64::MAX))?]);
        };
        let size = last / threads as i64 + 1;
        let part = |i: usize| {
            let from = i as i64 * size;
            // Nobody changes a snapshot. If it has lost its name, one reader is left.
            match Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                Ok(db) => run(&db, from..=from + size - 1).map_err(storage),
                Err(_) => self.query(|db| run(db, from..=from + size - 1)),
            }
        };
        std::thread::scope(|scope| {
            let part = &part;
            let parts: Vec<_> = (0..threads).map(|i| scope.spawn(move || part(i))).collect();
            let joined = parts.into_iter().map(|part| part.join());
            joined
                .map(|part| part.unwrap_or(Err(Error::Corrupt)))
                .collect()
        })
    }

    /// SQL for the rowids of both ends of the edges from a range of nodes.
    pub fn ends(&self) -> &'static str {
        match self.layout {
            Layout::Compact => "SELECT source,target FROM links WHERE source BETWEEN ? AND ?",
            Layout::Reference => {
                "SELECT s.rowid,t.rowid FROM nodes s CROSS JOIN edges e ON e.source=s.id
                CROSS JOIN nodes t ON t.id=e.target WHERE s.rowid BETWEEN ? AND ?"
            }
        }
    }

    /// Fails if there are more edges than `limit`, and reads no more than that.
    pub fn bounded_edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
        limit: usize,
    ) -> Result<Vec<Vec<Edge>>> {
        let count = Cell::new(0);
        let mut slots = self
            .batch(
                ids,
                edge_query(self.layout, direction),
                cancel,
                |r, slot: &mut Vec<Edge>| {
                    count.set(count.get() + 1);
                    if count.get() > limit {
                        return Err(rusqlite::Error::InvalidQuery);
                    }
                    slot.push(Edge {
                        source: r.get(1)?,
                        target: r.get(2)?,
                        kind: r.get(3)?,
                        line: r.get(4)?,
                        column: r.get(5)?,
                        metadata: r.get(6)?,
                        provenance: r.get(7)?,
                    });
                    Ok(())
                },
            )
            .map_err(|e| match count.get() > limit {
                true => Error::Unsupported,
                false => e,
            })?;
        for slot in &mut slots {
            check(cancel)?;
            direction.sort(slot);
        }
        check(cancel)?;
        Ok(slots)
    }

    pub fn ids(&self, cancel: &AtomicBool) -> Result<Vec<Id>> {
        check(cancel)?;
        let db = self
            .db
            .lock()
            .map_err(|_| Error::Storage("reader lock poisoned".into()))?;
        let mut stmt = db
            .prepare("SELECT id FROM nodes ORDER BY id")
            .map_err(storage)?;
        let mut ids = Vec::new();
        let mut rows = stmt.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            check(cancel)?;
            ids.push(row.get(0).map_err(storage)?);
        }
        Ok(ids)
    }
}

impl Reader for SqliteReader {
    fn view(&self) -> &View {
        &self.view
    }

    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.batch(ids, NODES, cancel, |r, slot| {
            *slot = Some(Node {
                id: r.get(1)?,
                kind: r.get(2)?,
                name: r.get(3)?,
                file: r.get(4)?,
                line: r.get(5)?,
                column: r.get(6)?,
                attributes: r.get(7)?,
            });
            Ok(())
        })
    }

    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        self.bounded_edges(ids, direction, cancel, usize::MAX)
    }
}

/// Return one adjacency slot per input, retaining only edges within the set.
pub fn between(reader: &dyn Reader, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
    check(cancel)?;
    let targets: HashSet<_> = ids.iter().collect();
    let mut slots = reader.edges(ids, Direction::Outgoing, cancel)?;
    for slot in &mut slots {
        check(cancel)?;
        slot.retain(|e| targets.contains(&e.target));
    }
    Ok(slots)
}

pub fn callers(
    reader: &dyn Reader,
    root: &str,
    max_depth: usize,
    cancel: &AtomicBool,
) -> Result<Vec<(Node, Edge)>> {
    chain(reader, root, max_depth, Direction::Incoming, cancel)
}

pub fn callees(
    reader: &dyn Reader,
    root: &str,
    max_depth: usize,
    cancel: &AtomicBool,
) -> Result<Vec<(Node, Edge)>> {
    chain(reader, root, max_depth, Direction::Outgoing, cancel)
}

fn chain(
    reader: &dyn Reader,
    root: &str,
    max_depth: usize,
    direction: Direction,
    cancel: &AtomicBool,
) -> Result<Vec<(Node, Edge)>> {
    check(cancel)?;
    let mut seen = HashSet::from([root.to_owned()]);
    let mut wave = vec![root.to_owned()];
    let mut result = Vec::new();
    for _ in 0..max_depth {
        if wave.is_empty() {
            break;
        }
        let slots = reader.edges(&wave, direction, cancel)?;
        wave.clear();
        let mut first = Vec::new();
        for edge in slots.into_iter().flatten() {
            check(cancel)?;
            if matches!(
                edge.kind.as_str(),
                "calls" | "references" | "instantiates" | "imports"
            ) {
                let id = direction.endpoints(&edge).1;
                if seen.insert(id.to_owned()) {
                    wave.push(id.to_owned());
                    first.push(edge);
                }
            }
        }
        let nodes = reader.nodes(&wave, cancel)?;
        wave.clear();
        for (node, edge) in nodes.into_iter().zip(first) {
            if let Some(node) = node {
                wave.push(node.id.clone());
                result.push((node, edge));
            }
        }
    }
    Ok(result)
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Impact {
    pub nodes: HashMap<Id, Node>,
    /// Node IDs in discovery order.
    pub order: Vec<Id>,
    pub edges: Vec<Edge>,
    pub roots: Vec<Id>,
}

pub fn impact(
    reader: &dyn Reader,
    root: &str,
    max_depth: usize,
    cancel: &AtomicBool,
) -> Result<Impact> {
    check(cancel)?;
    let mut graph = Impact::default();
    let Some(Some(node)) = reader.nodes(&[root.to_owned()], cancel)?.pop() else {
        return Ok(graph);
    };
    graph.roots.push(node.id.clone());
    graph.order.push(node.id.clone());
    graph.nodes.insert(node.id.clone(), node);
    let mut wave = vec![(root.to_owned(), 0usize)];
    let mut visited = HashSet::new();
    while !wave.is_empty() {
        check(cancel)?;
        let mut depths = HashMap::new();
        let mut expand = Vec::new();
        let mut containers = Vec::new();
        for (id, depth) in std::mem::take(&mut wave) {
            if !visited.insert(id.clone()) || depth >= max_depth {
                continue;
            }
            if matches!(
                graph.nodes[&id].kind.as_str(),
                "class" | "interface" | "struct" | "trait" | "protocol" | "module" | "enum"
            ) {
                containers.push(id.clone());
            }
            depths.insert(id.clone(), depth);
            expand.push(id);
        }
        // Containment costs no depth. Process it before dependencies, so a
        // child that is also a dependent is expanded at its parent's depth.
        for (direction, ids) in [
            (Direction::Outgoing, containers),
            (Direction::Incoming, expand),
        ] {
            if ids.is_empty() {
                continue;
            }
            let children = direction == Direction::Outgoing;
            let mut candidates = Vec::new();
            let mut missing = Vec::new();
            let mut pending = HashSet::new();
            for edge in reader.edges(&ids, direction, cancel)?.into_iter().flatten() {
                check(cancel)?;
                let (_, id) = direction.endpoints(&edge);
                if (edge.kind == "contains") != children || (children && visited.contains(id)) {
                    continue;
                }
                if !graph.nodes.contains_key(id) && pending.insert(id.to_owned()) {
                    missing.push(id.to_owned());
                }
                candidates.push(edge);
            }
            let mut fetched: HashMap<_, _> = reader
                .nodes(&missing, cancel)?
                .into_iter()
                .flatten()
                .map(|n| (n.id.clone(), n))
                .collect();
            for edge in candidates {
                check(cancel)?;
                let (parent, id) = direction.endpoints(&edge);
                let new = fetched.remove(id);
                if new.is_none() && !graph.nodes.contains_key(id) {
                    continue;
                }
                if children || new.is_some() {
                    wave.push((id.to_owned(), depths[parent] + usize::from(!children)));
                }
                if let Some(node) = new {
                    graph.order.push(node.id.clone());
                    graph.nodes.insert(node.id.clone(), node);
                }
                graph.edges.push(edge);
            }
        }
    }
    Ok(graph)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    static RUN: AtomicBool = AtomicBool::new(false);

    fn fixture() -> SqliteReader {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../../src/db/schema.sql"))
            .unwrap();
        for (id, kind) in [
            ("a", "class"),
            ("b", "method"),
            ("café", "function"),
            ("d", "function"),
            ("z", "function"),
        ] {
            db.execute("INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,end_line,start_column,end_column,decorators,updated_at)
                VALUES(?1,?2,?1,?1,'x.ts','typescript',1,9,0,4,'[]',123)",[id,kind]).unwrap();
        }
        db.execute_batch(
            r#"INSERT INTO edges(source,target,kind,line,col,metadata,provenance) VALUES
            ('a','b','contains',NULL,NULL,NULL,NULL),
            ('café','b','calls',5,2,NULL,NULL),
            ('café','b','calls',3,0,'{"x":1}','local'),
            ('d','café','instantiates',1,0,NULL,NULL),
            ('b','d','references',2,1,NULL,NULL);"#,
        )
        .unwrap();
        SqliteReader::pin(
            db,
            View {
                repository: "fixture".into(),
                generation: 1,
            },
        )
        .unwrap()
    }

    #[test]
    fn ordered_batches_and_lossless_rows() {
        let reader = fixture();
        let mut ids = vec!["b".to_owned(); 513];
        ids[1] = "absent".into();
        let nodes = reader.nodes(&ids, &RUN).unwrap();
        assert!(nodes[1].is_none());
        assert_eq!(nodes[0], nodes[512]);
        let attrs: Value = serde_json::from_str(&nodes[0].as_ref().unwrap().attributes).unwrap();
        assert_eq!(attrs.as_object().unwrap().len(), 14);
        assert_eq!(attrs["decorators"], "[]");
        assert!(attrs.get("updated_at").is_none());
        assert_eq!(reader.ids(&RUN).unwrap().len(), 5);
        let rows = reader.edges(&ids, Direction::Incoming, &RUN).unwrap();
        assert!(rows[1].is_empty());
        assert_eq!(rows[0], rows[512]);
        assert_eq!(rows[0].len(), 3);
        assert_eq!(rows[0][0].metadata.as_deref(), Some(r#"{"x":1}"#));
        assert_eq!(rows[0][0].provenance.as_deref(), Some("local"));
        assert_eq!(rows[0][2].line, None);
        let internal = between(&reader, &["café".into(), "b".into()], &RUN).unwrap();
        assert_eq!(internal[0], rows[0][..2]);
        assert!(internal[1].is_empty());
        assert!(reader
            .db
            .lock()
            .unwrap()
            .execute("DELETE FROM nodes", [])
            .is_err());
    }

    #[test]
    fn calls_deduplicate_but_impact_preserves_sites_and_container_depth() {
        let r = fixture();
        assert!(callers(&r, "b", 0, &RUN).unwrap().is_empty());
        let chain = callers(&r, "b", 8, &RUN).unwrap();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].0.id, "café");
        assert_eq!(chain[0].1.line, Some(3));
        assert_eq!(callees(&r, "b", 1, &RUN).unwrap()[0].0.id, "d");
        let g = impact(&r, "a", 1, &RUN).unwrap();
        assert_eq!(g.nodes.len(), 3);
        assert_eq!(g.edges.len(), 3);
        assert!(g.nodes.contains_key("café"));
        let leaf = impact(&r, "b", 8, &RUN).unwrap();
        assert!(!leaf.nodes.contains_key("a"));
        assert_eq!(leaf.edges.len(), 4);
        assert_eq!(impact(&r, "absent", 1, &RUN).unwrap(), Impact::default());
    }

    #[test]
    fn cancellation_includes_empty_requests() {
        let r = fixture();
        let stop = AtomicBool::new(true);
        assert_eq!(r.nodes(&[], &stop), Err(Error::Cancelled));
        assert_eq!(
            r.edges(&[], Direction::Outgoing, &stop),
            Err(Error::Cancelled)
        );
        assert_eq!(callers(&r, "a", 0, &stop), Err(Error::Cancelled));
        assert_eq!(impact(&r, "a", 1, &stop), Err(Error::Cancelled));
    }
}
