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
    resolve::{
        kept::Kept,
        lean::part::{Asked, Part},
        links_of,
        table::Compact,
        Hooks, Link,
    },
    value::{Text, Value},
};
use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::BTreeMap,
    ops::Range,
    sync::{atomic::AtomicBool, Arc, Mutex, OnceLock},
};

pub(crate) mod again;
pub(crate) mod delta;
mod row;
pub(crate) use row::{attributes, cells, Cell, COLUMNS};

pub(crate) type Number = u32;

/// One edge from a node of the file that holds it.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Row {
    pub source: Number,
    pub target: Number,
    line: Coordinate,
    column: Coordinate,
    label: u32,
}

impl Row {
    pub fn line(&self) -> Option<u32> {
        self.line.get()
    }
    pub fn column(&self) -> Option<u32> {
        self.column.get()
    }
}

/// A line or column in four bytes, one more than its number. None comes first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Coordinate(u32);

impl Coordinate {
    fn new(number: Option<u32>) -> Result<Self> {
        let next = number.map_or(Some(0), |n| n.checked_add(1));
        Ok(Self(next.ok_or(Error::Corrupt)?))
    }
    fn of(value: &Value) -> Result<Self> {
        Self::new(coordinate(value)?)
    }
    fn get(self) -> Option<u32> {
        self.0.checked_sub(1)
    }
}

/// What many edges have in common.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Label {
    pub kind: Text,
    pub metadata: Option<Box<str>>,
    pub provenance: Option<Text>,
}

impl Label {
    fn new([kind, about, provenance]: [&Value; 3]) -> Result<Self> {
        let text = |value: &Value| value.as_str().map(Text::from);
        Ok(Self {
            kind: text(kind).ok_or(Error::Corrupt)?,
            metadata: metadata(about).map(Into::into),
            provenance: text(provenance),
        })
    }
}

/// The edges of one file with their labels.
#[derive(Default)]
pub(crate) struct Rows {
    rows: Vec<Row>,
    labels: Vec<Label>,
}

impl Rows {
    pub fn iter(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter()
    }
    pub fn label(&self, row: &Row) -> &Label {
        &self.labels[row.label as usize]
    }
}

impl From<(Row, Label)> for Rows {
    fn from((row, label): (Row, Label)) -> Self {
        Self {
            rows: vec![Row { label: 0, ..row }],
            labels: vec![label],
        }
    }
}

/// The edges of a file, with what `delta` found out about them and its nodes.
#[derive(Default)]
pub(crate) struct Sealed {
    edges: Rows,
    sums: OnceLock<delta::Sums>,
    nodes: OnceLock<delta::Nodes>,
}

impl From<Rows> for Sealed {
    fn from(rows: Rows) -> Self {
        Self {
            edges: rows,
            ..Self::default()
        }
    }
}

impl std::ops::Deref for Sealed {
    type Target = Rows;
    fn deref(&self) -> &Rows {
        &self.edges
    }
}

/// Gives equal labels one number.
#[derive(Default)]
struct Labels {
    list: Vec<Label>,
    known: FastMap<Label, u32>,
    /// By address of what links share.
    shared: FastMap<usize, u32>,
}

impl Labels {
    fn number(&mut self, label: Label) -> u32 {
        let next = self.list.len() as u32;
        let number = *self.known.entry(label.clone()).or_insert(next);
        if number == next {
            self.list.push(label);
        }
        number
    }

    /// The link has to live as long as this.
    fn of(&mut self, link: &Link) -> Result<u32> {
        let key = Arc::as_ptr(&link.how).addr();
        if let Some(known) = self.shared.get(&key) {
            return Ok(*known);
        }
        let how = [&link.kind, &link.metadata, &link.provenance];
        let number = self.number(Label::new(how)?);
        self.shared.insert(key, number);
        Ok(number)
    }
}

/// The nodes of a snapshot.
pub(crate) struct Numbering<'a> {
    files: &'a Files,
    /// By number, in path and then extraction order. A repeated id has the
    /// place of its first node and the content of its last.
    nodes: Vec<Option<&'a Value>>,
    /// The first number of each file, and the end.
    starts: Vec<Number>,
    /// The numbers of the nodes, by id.
    numbers: Compact<Number>,
    /// Nodes with the id of an earlier one, after that one.
    repeated: Vec<(usize, usize)>,
}

type GiveNames<'s> = &'s dyn Fn(Vec<(Number, String)>);

/// What `NativeGraph` does while it links.
#[derive(Default)]
pub(crate) struct Steps<'s, 'a> {
    /// The nodes, if they are known.
    pub nodes: Option<Arc<Numbering<'a>>>,
    /// Gets the nodes with another name than their file gives them, before any link.
    pub renames: Option<GiveNames<'s>>,
    /// See `Hooks::kept`.
    pub kept: Option<&'s Mutex<Kept>>,
    /// Gives and gets what is known of the last view.
    pub before: Option<&'s mut Option<again::Before>>,
    /// Runs when `kept` has all links.
    pub linked: Option<&'s dyn Fn(&Numbering<'a>)>,
}

pub struct NativeGraph<'a> {
    view: View,
    pub(crate) unresolved: BTreeMap<&'a str, Vec<Cow<'a, Value>>>,
    own: Arc<Numbering<'a>>,
    names: FastMap<Number, String>,
    /// By file of the source, then ordered by source.
    edges: Vec<Arc<Sealed>>,
    /// Whether another view can use the edges, so that sums are kept.
    lasting: bool,
    /// Target, file and index of each edge, in order.
    incoming: OnceLock<Vec<(Number, u32, u32)>>,
}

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
pub(crate) fn complete(raw: &Value) -> Option<&str> {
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
pub(crate) type Routed = (Rows, Vec<(usize, Row, Label)>);

fn id_of<'a>(nodes: &[Option<&'a Value>], number: Number) -> &'a str {
    let id = nodes[number as usize].and_then(|node| node["id"].as_str());
    id.unwrap_or_default()
}

impl<'a> Numbering<'a> {
    pub fn of(files: &'a Files) -> Result<Self> {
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
        let ranges = parallel::ranges(starts[files.len()] as usize, 4096);
        let mut nodes = parallel::map(&ranges, |range| {
            let nodes = range.clone().map(|number| {
                let node = raw(number as Number);
                complete(node).map(|_| node)
            });
            nodes.collect::<Vec<_>>()
        })
        .concat();
        let repeated = Mutex::new(Vec::new());
        let numbers = Compact::gather(
            files.len(),
            |file, emit| {
                let own = starts[file]..starts[file + 1];
                own.filter(|n| nodes[*n as usize].is_some()).for_each(emit);
            },
            |number| id_of(&nodes, number),
            |first, later| {
                let mut repeated = repeated.lock().expect("no panic");
                repeated.push((*first as usize, later as usize));
            },
        );
        let mut repeated = repeated.into_inner().expect("no panic");
        for (first, later) in &repeated {
            nodes[*first] = nodes[*later].take();
        }
        repeated.sort_unstable();
        Ok(Self {
            files,
            nodes,
            starts,
            numbers,
            repeated,
        })
    }

    /// The number of the node with this id.
    pub fn number(&self, id: &str) -> Option<Number> {
        self.numbers.get(id, |number| id_of(&self.nodes, number))
    }

    /// The numbers of the nodes of a file. Some have no node.
    pub fn range(&self, file: usize) -> Range<Number> {
        self.starts[file]..self.starts[file + 1]
    }

    /// The position of the file of the node with this id, and its place there.
    pub fn node_at(&self, id: &str) -> Option<(usize, usize)> {
        let number = self.number(id)?;
        let file = file_of(&self.starts, number);
        Some((file, (number - self.starts[file]) as usize))
    }

    /// Whether a number stands for a node.
    pub fn has(&self, number: Number) -> bool {
        self.nodes[number as usize].is_some()
    }

    fn row(&self, link: &Link, labels: &mut Labels) -> Result<Option<Row>> {
        let source = link.source.as_str().ok_or(Error::Corrupt)?;
        let target = link.target.as_str().ok_or(Error::Corrupt)?;
        let (Some(source), Some(target)) = (self.number(source), self.number(target)) else {
            return Ok(None);
        };
        Ok(Some(Row {
            source,
            target,
            line: Coordinate::of(&link.line)?,
            column: Coordinate::of(&link.column)?,
            label: labels.of(link)?,
        }))
    }

    /// Both ends of an extracted edge must be complete nodes of its file.
    fn extracted(&self, file: usize) -> Result<Routed> {
        let content = self.files.at(file).1;
        let nodes = content["nodes"].as_array().ok_or(Error::Corrupt)?;
        let ids = nodes.iter().filter_map(complete);
        let local: FastMap<&str, _> = ids.map(|id| (id, self.number(id))).collect();
        let edges = self.files.edges(file);
        let mut labels = Labels::default();
        let mut routed = Routed::default();
        let mut last = None;
        for edge in edges.as_array().ok_or(Error::Corrupt)? {
            let end = |key: &str| *local.get(edge[key].as_str()?)?;
            let (Some(source), Some(target)) = (end("source"), end("target")) else {
                continue;
            };
            let how = [&edge["kind"], &edge["metadata"], &edge["provenance"]];
            let label = match last {
                Some((known, label)) if known == how => label,
                _ => labels.number(Label::new(how)?),
            };
            last = Some((how, label));
            let row = Row {
                source,
                target,
                line: Coordinate::of(&edge["line"])?,
                column: Coordinate::of(&edge["column"])?,
                label,
            };
            self.place(file, row, &labels, &mut routed);
        }
        routed.0.labels = labels.list;
        Ok(routed)
    }

    fn route(&self, own: usize, links: &[Link]) -> Result<Routed> {
        let mut labels = Labels::default();
        let mut routed = Routed::default();
        routed.0.rows.reserve_exact(links.len());
        for link in links {
            if let Some(row) = self.row(link, &mut labels)? {
                self.place(own, row, &labels, &mut routed);
            }
        }
        routed.0.labels = labels.list;
        Ok(routed)
    }

    /// Add an edge of a part to those of the file `own` or to the others.
    fn place(&self, own: usize, row: Row, labels: &Labels, (rows, rest): &mut Routed) {
        if own < self.files.len() && self.range(own).contains(&row.source) {
            return rows.rows.push(row);
        }
        let label = labels.list[row.label as usize].clone();
        rest.push((file_of(&self.starts, row.source), row, label));
    }
}

/// The edges of a file from parts in order.
/// idx_edges_identity and INSERT OR IGNORE keep the first row per site,
/// including sites where both coordinates are absent.
fn merge(parts: Vec<Rows>) -> Rows {
    let mut rows = Vec::with_capacity(parts.iter().map(|p| p.rows.len()).sum());
    let mut labels = Labels::default();
    for part in parts {
        let numbers: Vec<u32> = (part.labels.into_iter())
            .map(|label| labels.number(label))
            .collect();
        rows.extend(part.rows.into_iter().map(|row| Row {
            label: numbers[row.label as usize],
            ..row
        }));
    }
    let labels = labels.list;
    let mut seen = FastSet::default();
    rows.retain(|r| {
        let kind = labels[r.label as usize].kind.as_str();
        seen.insert((r.source, r.target, kind, r.line, r.column))
    });
    rows.sort_by_key(|r| r.source);
    rows.shrink_to_fit();
    Rows { rows, labels }
}

fn file_of(starts: &[Number], number: Number) -> usize {
    starts.partition_point(|start| *start <= number) - 1
}

impl<'a> NativeGraph<'a> {
    pub fn build(view: View, files: &'a Files) -> Result<Self> {
        Self::with_compiler_edges(view, files, Vec::new())
    }

    pub fn with_compiler_edges(view: View, files: &'a Files, compiled: Vec<Edge>) -> Result<Self> {
        Ok(Self::make(view, files, compiled, None, Steps::default())?.0)
    }

    /// The edges of some files among others that these see. See `links_of`.
    pub fn part(view: View, files: &'a Files, part: Part) -> Result<(Self, Option<Asked>)> {
        Self::make(view, files, Vec::new(), Some(part), Steps::default())
    }

    /// `build` in steps.
    pub(crate) fn in_steps(view: View, files: &'a Files, steps: Steps<'_, 'a>) -> Result<Self> {
        Ok(Self::make(view, files, Vec::new(), None, steps)?.0)
    }

    /// As `with_compiler_edges`, with the links that are known from the last edit.
    pub(crate) fn after(
        view: View,
        files: &'a Files,
        compiled: Vec<Edge>,
        kept: &Mutex<Kept>,
        before: &mut Option<again::Before>,
        linked: Option<&dyn Fn(&Numbering<'a>)>,
    ) -> Result<Self> {
        let steps = Steps {
            kept: Some(kept),
            before: Some(before),
            linked,
            ..Steps::default()
        };
        Ok(Self::make(view, files, compiled, None, steps)?.0)
    }

    fn make(
        view: View,
        files: &'a Files,
        compiled: Vec<Edge>,
        part: Option<Part>,
        steps: Steps<'_, 'a>,
    ) -> Result<(Self, Option<Asked>)> {
        let own = match steps.nodes {
            Some(own) => own,
            None => Arc::new(Numbering::of(files)?),
        };
        let places: Vec<_> = match &part {
            Some(part) => part.only.clone(),
            None => (0..files.len()).collect(),
        };
        let lean = Mutex::new(FastMap::default());
        let keep = |file: usize, links: Vec<Link>| {
            let routed = own.route(file, &links);
            drop(links);
            lean.lock().expect("no panic").insert(file, routed);
        };
        let names = OnceLock::new();
        let rename = |renames: &BTreeMap<String, String>| {
            let all = renames.iter();
            let all = all.filter_map(|(id, name)| Some((own.number(id)?, name.clone())));
            let all: Vec<_> = all.collect();
            if let Some(give) = steps.renames {
                give(all.clone());
            }
            let _ = names.set(all);
        };
        let hooks = Hooks {
            lean: Some(&keep),
            renames: Some(&rename),
            kept: steps.kept,
        };
        let (mut resolution, asked) = links_of(files, part, &hooks);
        let mut lean = lean.into_inner().expect("no panic");
        if let Some(run) = steps.linked {
            run(&own);
        }
        phase("route links");
        let parts = std::mem::take(&mut resolution.edges);
        let names = names.into_inner().unwrap_or_default().into_iter().collect();
        if let Some(before) = steps.before.filter(|_| compiled.is_empty()) {
            let (edges, next) = again::edges(&own, parts, lean, before.take())?;
            *before = Some(next);
            let own = Self {
                unresolved: resolution.unresolved,
                view,
                own,
                names,
                edges,
                lasting: true,
                incoming: OnceLock::new(),
            };
            return Ok((own, asked));
        }
        let extracted = parallel::map(&places, |file| Ok((*file, own.extracted(*file)?)));
        let parts = parts
            .into_iter()
            .enumerate()
            .map(|(i, part)| (part, lean.remove(&i)));
        let resolved = parallel::map_owned(parts.collect(), |i, (part, known)| {
            // A part of no single file takes any place.
            let routed = known.unwrap_or_else(|| own.route(i, &part));
            Ok((i % files.len().max(1), routed?))
        });
        let mut parts: Vec<Vec<Rows>> = Vec::new();
        parts.resize_with(files.len(), Vec::new);
        for part in extracted.into_iter().chain(resolved) {
            let (i, (own, rest)): (usize, Routed) = part?;
            // A part without edges of its own can be none of a file.
            if !own.rows.is_empty() {
                parts[i].push(own);
            }
            for (file, row, label) in rest {
                parts[file].push(Rows::from((row, label)));
            }
        }
        for edge in compiled {
            let ends = own.number(&edge.source).zip(own.number(&edge.target));
            let Some((source, target)) = ends else {
                continue;
            };
            let row = Row {
                source,
                target,
                line: Coordinate::new(edge.line)?,
                column: Coordinate::new(edge.column)?,
                label: 0,
            };
            // A compiler link keeps its text.
            let label = Label {
                kind: edge.kind.as_str().into(),
                metadata: edge.metadata.map(Into::into),
                provenance: edge.provenance.as_deref().map(Into::into),
            };
            parts[file_of(&own.starts, source)].push(Rows::from((row, label)));
        }
        phase("order links");
        let edges = parallel::map_owned(parts, |_, parts| Arc::new(merge(parts).into()));
        let own = Self {
            unresolved: resolution.unresolved,
            view,
            own,
            names,
            edges,
            lasting: false,
            incoming: OnceLock::new(),
        };
        Ok((own, asked))
    }

    /// The number of files.
    pub(crate) fn len(&self) -> usize {
        self.own.files.len()
    }

    /// In path and then extraction order.
    pub fn ids(&self) -> Vec<Id> {
        let nodes = self.own.nodes.iter().flatten();
        nodes.filter_map(|n| complete(n)).map(Id::from).collect()
    }

    /// The IDs of the nodes of some files.
    pub(crate) fn ids_of(&self, files: &[usize]) -> Vec<Id> {
        let numbers = files.iter().flat_map(|file| self.numbers(*file));
        let nodes = numbers.filter_map(|number| self.own.nodes[number as usize]);
        nodes.filter_map(complete).map(Id::from).collect()
    }

    pub(crate) fn id(&self, number: Number) -> &'a str {
        let node = self.own.nodes[number as usize];
        node.and_then(complete).unwrap_or_default()
    }

    /// The number of the node with this id.
    pub(crate) fn number(&self, id: &str) -> Option<Number> {
        self.own.number(id)
    }

    /// The numbers of the nodes of a file. Some have no node.
    pub(crate) fn numbers(&self, file: usize) -> Range<Number> {
        self.own.range(file)
    }

    /// The edges of one file, by source and then as readers order them.
    pub(crate) fn ordered(&self, file: usize) -> Vec<(&Row, &Label)> {
        let of = &self.edges[file];
        let mut rows: Vec<_> = of.iter().map(|r| (r, of.label(r))).collect();
        rows.sort_by(|(a, x), (b, y)| {
            (a.source.cmp(&b.source))
                .then_with(|| utf16(x.kind.as_str(), y.kind.as_str()))
                .then_with(|| utf16(self.id(a.target), self.id(b.target)))
                .then_with(|| (a.line, a.column).cmp(&(b.line, b.column)))
        });
        rows
    }

    fn outgoing(&self, number: Number) -> impl Iterator<Item = (&Row, &Label)> {
        let of = &self.edges[file_of(&self.own.starts, number)];
        let rows = &of.rows;
        let start = rows.partition_point(|r| r.source < number);
        let len = rows[start..].partition_point(|r| r.source == number);
        rows[start..start + len].iter().map(|r| (r, of.label(r)))
    }

    fn incoming(&self, number: Number) -> impl Iterator<Item = (&Row, &Label)> {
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
            .map(|(_, file, i)| {
                let of = &self.edges[*file as usize];
                let row = &of.rows[*i as usize];
                (row, of.label(row))
            })
    }

    fn edge(&self, (row, label): (&Row, &Label)) -> Edge {
        Edge {
            source: self.id(row.source).into(),
            target: self.id(row.target).into(),
            kind: label.kind.as_str().into(),
            line: row.line(),
            column: row.column(),
            metadata: label.metadata.as_deref().map(str::to_owned),
            provenance: label.provenance.as_ref().map(|p| p.as_str().to_owned()),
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
                match self.own.number(id) {
                    Some(number) => self.node(number),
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
            let mut slot: Vec<Edge> = match (self.own.number(id), direction) {
                (None, _) => Vec::new(),
                (Some(number), Direction::Outgoing) => {
                    self.outgoing(number).map(|r| self.edge(r)).collect()
                }
                (Some(number), Direction::Incoming) => {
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

    #[test]
    fn a_repeated_id_has_the_first_place_and_the_last_content() {
        let node = |id: &str, name: &str, path: &str| json!({"id":id,"kind":"function","name":name,"language":"c","filePath":path});
        let file = |nodes: Value| json!({"nodes":nodes,"edges":[]});
        let files = Files::from([
            (
                "a.c".into(),
                file(json!([
                    node("x", "first", "a.c"),
                    node("y", "y", "a.c"),
                    node("x", "second", "a.c")
                ])),
            ),
            (
                "b.c".into(),
                file(json!([node("x", "", "b.c"), node("x", "third", "b.c")])),
            ),
        ]);
        let own = Numbering::of(&files).unwrap();
        assert_eq!(
            [own.number("x"), own.number("y"), own.number("z")],
            [Some(0), Some(1), None]
        );
        assert_eq!(
            (0..5).map(|n| own.has(n)).collect::<Vec<_>>(),
            [true, true, false, false, false]
        );
        assert_eq!(own.nodes[0].unwrap()["name"], "third");
    }

    #[test]
    fn lines_keep_their_number_and_order() {
        let all = [None, Some(0), Some(7), Some(u32::MAX - 1)];
        let kept = all.map(|n| Coordinate::new(n).unwrap());
        assert_eq!(kept.map(Coordinate::get), all);
        assert!(kept.is_sorted());
        assert!(Coordinate::new(Some(u32::MAX)).is_err());
    }
}
