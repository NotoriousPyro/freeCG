// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Project decoded files and their resolved references into one immutable view.
//! The view borrows the files. Nodes have numbers, and an edge names its two
//! ends by number, because a large repository has millions of them.
use crate::check;
use freecg_contracts::{phase, Direction, Edge, Error, Id, Node, Reader, Result, View};
use freecg_extraction::{
    files::{FastMap, FastSet, Files},
    parallel,
    resolve::{links, table::Table, Link},
    value::Value,
};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::BTreeMap,
    ops::Range,
    sync::{atomic::AtomicBool, OnceLock},
};

pub(crate) mod delta;
mod row;
pub(crate) use row::{attributes, Cell, COLUMNS};

type Number = u32;

/// One edge from a node of the file that holds it.
pub(crate) struct Row {
    pub source: Number,
    pub target: Number,
    kind: Value,
    pub line: Option<u32>,
    pub column: Option<u32>,
    metadata: Metadata,
    provenance: Value,
}

enum Metadata {
    Fields(Value),
    /// A compiler link keeps its text.
    Text(Option<String>),
}

impl Row {
    pub fn kind(&self) -> &str {
        self.kind.as_str().unwrap_or_default()
    }
    pub fn metadata(&self) -> Option<Cow<'_, str>> {
        match &self.metadata {
            Metadata::Fields(value) => metadata(value).map(Cow::Owned),
            Metadata::Text(text) => text.as_deref().map(Cow::Borrowed),
        }
    }
    pub fn provenance(&self) -> Option<&str> {
        self.provenance.as_str()
    }
}

pub struct NativeGraph<'a> {
    view: View,
    files: &'a Files,
    pub(crate) unresolved: BTreeMap<&'a str, Vec<Cow<'a, Value>>>,
    /// By number, in path and then extraction order. A repeated id has the
    /// place of its first node and the content of its last.
    nodes: Vec<Option<&'a Value>>,
    /// The first number of each file, and the end.
    starts: Vec<Number>,
    numbers: Numbers<'a>,
    names: FastMap<Number, String>,
    /// By file of the source, then ordered by source.
    edges: Vec<Vec<Row>>,
    /// Target, file and index of each edge, in order.
    incoming: OnceLock<Vec<(Number, u32, u32)>>,
}

/// The numbers of the first and the last node with an id.
type Numbers<'a> = Table<'a, Option<(Number, Number)>>;

fn coordinate(value: &Value) -> Result<Option<u32>> {
    if value.is_null() {
        return Ok(None);
    }
    let number = value.as_u64().ok_or(Error::Corrupt)?;
    Ok(Some(u32::try_from(number).map_err(|_| Error::Corrupt)?))
}

fn json_text(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| value.to_string())
}

/// Match the required-field filter before storeFileBundle.
fn complete(raw: &Value) -> Option<&str> {
    let required = |key: &str| raw[key].as_str().filter(|text| !text.is_empty());
    for key in ["kind", "name", "filePath", "language"] {
        required(key)?;
    }
    required("id")
}

fn metadata(value: &Value) -> Option<String> {
    // Match JSON.stringify order. One sequence fits every synthesizer of the reference.
    const SYNTHESIZED: &[&str] = &[
        "synthesizedBy",
        "event",
        "via",
        "field",
        "optionPath",
        "route",
        "requestType",
        "viaSuffix",
        "componentName",
        "registeredAt",
    ];
    const RESOLVED: &[&str] = &["confidence", "resolvedBy", "refName", "refKind", "fnRef"];
    if let Some(map) = value.as_object() {
        let order = if map.contains_key("synthesizedBy") {
            SYNTHESIZED
        } else {
            RESOLVED
        };
        let fields: Vec<_> = order
            .iter()
            .filter_map(|k| Some(format!(r#""{k}":{}"#, map.get(k)?)))
            .collect();
        if !fields.is_empty() && fields.len() == map.len() {
            return Some(format!("{{{}}}", fields.join(",")));
        }
    }
    json_text(value)
}

/// As `Direction::sort` compares texts, without decoding them: the order of
/// UTF-16 units, where surrogates come before the end of the basic plane.
fn utf16(a: &str, b: &str) -> Ordering {
    let mut pairs = a.bytes().zip(b.bytes());
    match pairs.find(|(x, y)| x != y) {
        None => a.len().cmp(&b.len()),
        Some((x, y)) if x.min(y) >= 0xEE && (x >= 0xF0) != (y >= 0xF0) => y.cmp(&x),
        Some((x, y)) => x.cmp(&y),
    }
}

/// Where the edges of one part of the resolution go: those of its own file,
/// and the others with the position of their file.
type Routed = (Vec<Row>, Vec<(usize, Row)>);

struct Router<'a, 'n> {
    files: &'a Files,
    starts: &'n [Number],
    numbers: &'n Numbers<'a>,
}

impl Router<'_, '_> {
    fn number(&self, id: &str) -> Option<Number> {
        self.numbers.get(id)?.map(|(first, _)| first)
    }

    fn row(&self, link: Link) -> Result<Option<Row>> {
        let source = link.source.as_str().ok_or(Error::Corrupt)?;
        let target = link.target.as_str().ok_or(Error::Corrupt)?;
        let (Some(source), Some(target)) = (self.number(source), self.number(target)) else {
            return Ok(None);
        };
        link.kind.as_str().ok_or(Error::Corrupt)?;
        Ok(Some(Row {
            source,
            target,
            line: coordinate(&link.line)?,
            column: coordinate(&link.column)?,
            kind: link.kind,
            metadata: Metadata::Fields(link.metadata),
            provenance: link.provenance,
        }))
    }

    /// Both ends of an extracted edge must be complete nodes of its file.
    fn extracted(&self, file: usize) -> Result<Routed> {
        let content = self.files.at(file).1;
        let nodes = content["nodes"].as_array().ok_or(Error::Corrupt)?;
        let local: FastSet<&str> = nodes.iter().filter_map(complete).collect();
        let is_local = |id: &Value| id.as_str().is_some_and(|id| local.contains(id));
        let edges = content["edges"].as_array().ok_or(Error::Corrupt)?;
        let edges = edges
            .iter()
            .filter(|e| is_local(&e["source"]) && is_local(&e["target"]));
        self.route(
            file,
            edges.map(|e| Link {
                source: e["source"].clone(),
                target: e["target"].clone(),
                kind: e["kind"].clone(),
                line: e["line"].clone(),
                column: e["column"].clone(),
                metadata: e["metadata"].clone(),
                provenance: e["provenance"].clone(),
            }),
        )
    }

    fn route(&self, own: usize, links: impl Iterator<Item = Link>) -> Result<Routed> {
        let mut out = Routed::default();
        for link in links {
            let Some(row) = self.row(link)? else { continue };
            match file_of(self.starts, row.source) {
                file if file == own => out.0.push(row),
                file => out.1.push((file, row)),
            }
        }
        Ok(out)
    }
}

fn file_of(starts: &[Number], number: Number) -> usize {
    starts.partition_point(|start| *start <= number) - 1
}

impl<'a> NativeGraph<'a> {
    pub fn build(view: View, files: &'a Files) -> Result<Self> {
        Self::with_compiler_edges(view, files, Vec::new())
    }

    pub fn with_compiler_edges(view: View, files: &'a Files, compiled: Vec<Edge>) -> Result<Self> {
        phase("number nodes");
        let mut starts = vec![0];
        for file in files.values() {
            let count = file["nodes"].as_array().ok_or(Error::Corrupt)?.len();
            let next = u32::try_from(count)
                .ok()
                .and_then(|count| count.checked_add(starts[starts.len() - 1]))
                .ok_or(Error::Unsupported)?;
            starts.push(next);
        }
        let raw = |number: Number| {
            let file = file_of(&starts, number);
            &files.at(file).1["nodes"][(number - starts[file]) as usize]
        };
        let numbers = Numbers::gather(
            files,
            |file, content, emit| {
                let nodes = content["nodes"].as_array().into_iter().flatten();
                for (number, node) in (starts[file]..).zip(nodes) {
                    if let Some(id) = complete(node) {
                        emit(id, number);
                    }
                }
            },
            |slot, number| {
                let first = slot.map_or(number, |(first, _)| first);
                *slot = Some((first, number));
            },
        );
        let ranges = parallel::ranges(starts[files.len()] as usize, 4096);
        let nodes = parallel::map(&ranges, |range| {
            let nodes = range.clone().map(|number| {
                let number = number as Number;
                let (first, last) = (*numbers.get(complete(raw(number))?)?)?;
                (first == number).then(|| raw(last))
            });
            nodes.collect::<Vec<_>>()
        })
        .concat();

        let mut resolution = links(files);
        let router = Router {
            files,
            starts: &starts,
            numbers: &numbers,
        };
        phase("route links");
        let places: Vec<_> = (0..files.len()).collect();
        let extracted = parallel::map(&places, |file| router.extracted(*file));
        let resolved = parallel::map_owned(std::mem::take(&mut resolution.edges), |i, part| {
            router.route(i, part.into_iter())
        });
        // Per file, its edges in the order of their parts.
        let mut parts: Vec<Vec<(usize, Vec<Row>)>> = Vec::new();
        parts.resize_with(files.len(), Vec::new);
        for (i, part) in extracted.into_iter().chain(resolved).enumerate() {
            let (own, rest) = part?;
            // A part without edges of its own can be none of a file.
            if !own.is_empty() {
                parts[i % files.len()].push((i, own));
            }
            for (file, row) in rest {
                match parts[file].last_mut().filter(|(part, _)| *part == i) {
                    Some((_, rows)) => rows.push(row),
                    None => parts[file].push((i, vec![row])),
                }
            }
        }
        for edge in compiled {
            let ends = router.number(&edge.source).zip(router.number(&edge.target));
            let Some((source, target)) = ends else {
                continue;
            };
            let row = Row {
                source,
                target,
                kind: edge.kind.into(),
                line: edge.line,
                column: edge.column,
                metadata: Metadata::Text(edge.metadata),
                provenance: edge.provenance.into(),
            };
            parts[file_of(&starts, source)].push((usize::MAX, vec![row]));
        }
        phase("order links");
        // idx_edges_identity and INSERT OR IGNORE keep the first row per site,
        // including sites where both coordinates are absent.
        let edges = parallel::map_owned(parts, |_, parts| {
            let mut rows: Vec<Row> = Vec::with_capacity(parts.iter().map(|p| p.1.len()).sum());
            rows.extend(parts.into_iter().flat_map(|(_, rows)| rows));
            let mut seen = FastSet::default();
            let first: Vec<bool> = rows
                .iter()
                .map(|r| seen.insert((r.source, r.target, r.kind(), r.line, r.column)))
                .collect();
            let mut first = first.into_iter();
            rows.retain(|_| first.next() == Some(true));
            rows.sort_by_key(|r| r.source);
            rows
        });
        let mut names = FastMap::default();
        for (id, name) in std::mem::take(&mut resolution.renames) {
            if let Some(number) = router.number(&id) {
                names.insert(number, name);
            }
        }
        Ok(Self {
            unresolved: resolution.unresolved,
            view,
            files,
            nodes,
            starts,
            numbers,
            names,
            edges,
            incoming: OnceLock::new(),
        })
    }

    /// The number of files.
    pub(crate) fn len(&self) -> usize {
        self.files.len()
    }

    /// In path and then extraction order.
    pub fn ids(&self) -> Vec<Id> {
        let nodes = self.nodes.iter().flatten();
        nodes.filter_map(|n| complete(n)).map(Id::from).collect()
    }

    pub(crate) fn id(&self, number: Number) -> &'a str {
        let node = self.nodes[number as usize];
        node.and_then(complete).unwrap_or_default()
    }

    /// The number of the node with this id.
    pub(crate) fn number(&self, id: &str) -> Option<Number> {
        self.numbers.get(id)?.map(|(first, _)| first)
    }

    /// The numbers of the nodes of a file. Some have no node.
    pub(crate) fn numbers(&self, file: usize) -> Range<Number> {
        self.starts[file]..self.starts[file + 1]
    }

    /// The edges of one file, by source and then as readers order them.
    pub(crate) fn ordered(&self, file: usize) -> Vec<&Row> {
        let mut rows: Vec<_> = self.edges[file].iter().collect();
        rows.sort_by(|a, b| {
            (a.source.cmp(&b.source))
                .then_with(|| utf16(a.kind(), b.kind()))
                .then_with(|| utf16(self.id(a.target), self.id(b.target)))
                .then_with(|| (a.line, a.column).cmp(&(b.line, b.column)))
        });
        rows
    }

    fn outgoing(&self, number: Number) -> &[Row] {
        let rows = &self.edges[file_of(&self.starts, number)];
        let start = rows.partition_point(|r| r.source < number);
        let len = rows[start..].partition_point(|r| r.source == number);
        &rows[start..start + len]
    }

    fn incoming(&self, number: Number) -> impl Iterator<Item = &Row> {
        let all = self.incoming.get_or_init(|| {
            let mut all = Vec::new();
            for (file, rows) in self.edges.iter().enumerate() {
                let rows = rows.iter().enumerate();
                all.extend(rows.map(|(i, r)| (r.target, file as u32, i as u32)));
            }
            all.sort_unstable();
            all
        });
        let start = all.partition_point(|(target, ..)| *target < number);
        all[start..]
            .iter()
            .take_while(move |(target, ..)| *target == number)
            .map(|(_, file, i)| &self.edges[*file as usize][*i as usize])
    }

    fn edge(&self, row: &Row) -> Edge {
        Edge {
            source: self.id(row.source).into(),
            target: self.id(row.target).into(),
            kind: row.kind().into(),
            line: row.line,
            column: row.column,
            metadata: row.metadata().map(Cow::into_owned),
            provenance: row.provenance().map(str::to_owned),
        }
    }

    fn node(&self, number: Number) -> Result<Option<Node>> {
        let Some(cells) = self.cells(number)? else {
            return Ok(None);
        };
        let text = |i: usize| match &cells[i] {
            Cell::Text(text) => text.to_string(),
            _ => String::new(),
        };
        let count = |i: usize| match cells[i] {
            Cell::Int(n) => n,
            _ => 0,
        };
        Ok(Some(Node {
            id: text(0),
            kind: text(1),
            name: text(2),
            file: text(3),
            line: count(4),
            column: count(5),
            attributes: attributes(&cells),
        }))
    }

    /// Free the edges in the background. That takes longer than the update.
    pub fn discard(self) {
        let edges = self.edges;
        std::thread::spawn(move || drop(edges));
    }
}

impl Reader for NativeGraph<'_> {
    fn view(&self) -> &View {
        &self.view
    }

    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        check(cancel)?;
        ids.iter()
            .map(|id| {
                check(cancel)?;
                match self.numbers.get(id).copied().flatten() {
                    Some((number, _)) => self.node(number),
                    None => Ok(None),
                }
            })
            .collect()
    }

    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        check(cancel)?;
        let mut slots = Vec::with_capacity(ids.len());
        for id in ids {
            check(cancel)?;
            let mut slot: Vec<Edge> = match (self.numbers.get(id).copied().flatten(), direction) {
                (None, _) => Vec::new(),
                (Some((number, _)), Direction::Outgoing) => {
                    let rows = self.outgoing(number).iter();
                    rows.map(|r| self.edge(r)).collect()
                }
                (Some((number, _)), Direction::Incoming) => {
                    self.incoming(number).map(|r| self.edge(r)).collect()
                }
            };
            direction.sort(&mut slot);
            slots.push(slot);
        }
        check(cancel)?;
        Ok(slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freecg_extraction::value::json;

    #[test]
    fn preserves_sqlite_rows_and_reader_slots() {
        let file = json!({
            "nodes": [
                {"id":"a","kind":"file","name":"a.ts","language":"typescript","filePath":"a.ts"},
                {"id":"b","kind":"function","name":"f","language":"typescript","filePath":"a.ts",
                 "qualifiedName":"f","isExported":true,"typeParameters":["T"]}
            ],
            "edges": [
                {"source":"a","target":"b","kind":"contains","provenance":"tree-sitter"},
                {"source":"a","target":"b","kind":"contains"},
                {"source":"a","target":"missing","kind":"contains"}
            ],
            "unresolvedReferences": [
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":4},
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":0},
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":0}
            ]
        });
        let view = View {
            repository: "test".into(),
            generation: 1,
        };
        let files = Files::from([("a.ts".into(), file)]);
        let graph = NativeGraph::build(view, &files).unwrap();
        let cancel = AtomicBool::new(false);
        let ids = ["b", "missing", "b"].map(String::from);
        let nodes = graph.nodes(&ids, &cancel).unwrap();
        assert_eq!(nodes[0], nodes[2]);
        assert!(nodes[1].is_none());
        assert_eq!(
            nodes[0].as_ref().unwrap().attributes,
            r#"{"qualified_name":"f","language":"typescript","end_line":0,"end_column":0,"docstring":null,"signature":null,"visibility":null,"is_exported":1,"is_async":0,"is_static":0,"is_abstract":0,"decorators":null,"type_parameters":"[\"T\"]","return_type":null}"#
        );
        let slots = graph.edges(&ids, Direction::Incoming, &cancel).unwrap();
        assert_eq!(slots[0], slots[2]);
        assert!(slots[1].is_empty());
        let outgoing = graph
            .edges(&graph.ids(), Direction::Outgoing, &cancel)
            .unwrap();
        assert_eq!(outgoing[0], slots[0]);
        assert_eq!(slots[0].len(), 3);
        assert_eq!(slots[0][0].column, Some(0));
        assert_eq!(slots[0][1].column, Some(4));
        assert_eq!(
            slots[0][0].metadata.as_deref(),
            Some(r#"{"confidence":0.9,"resolvedBy":"exact-match","refName":"f"}"#)
        );
        assert_eq!(slots[0][2].provenance.as_deref(), Some("tree-sitter"));
        let stopped = AtomicBool::new(true);
        assert_eq!(graph.nodes(&[], &stopped), Err(Error::Cancelled));
        assert_eq!(
            graph.edges(&ids, Direction::Outgoing, &stopped),
            Err(Error::Cancelled)
        );
    }
}
