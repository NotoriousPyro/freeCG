// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! One request's view of the graph. Every read is batched and remembered.
use super::super::{
    symbols,
    tools::{Failure, Outcome},
};
use freecg_contracts::{Direction, Edge, Error};
use freecg_overlay::catalog::{Catalog, Filter, Symbol};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub type Node = Rc<Symbol>;
pub type Link = Rc<Edge>;

/// A file's text with its line starts.
pub struct Source {
    pub text: String,
    starts: Vec<usize>,
}

impl Source {
    pub fn new(text: String) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self { text, starts }
    }

    pub fn lines(&self) -> usize {
        self.starts.len()
    }

    /// Lines `first..=last`, counted from 1, without the final line break.
    pub fn cut(&self, first: u32, last: u32) -> &str {
        let (first, last) = (first.max(1) as usize, (last as usize).min(self.lines()));
        if first > last {
            return "";
        }
        let end = self.starts.get(last).map_or(self.text.len(), |s| s - 1);
        &self.text[self.starts[first - 1]..end]
    }
}

/// Nodes in insertion order.
#[derive(Default)]
pub struct Nodes {
    list: Vec<Node>,
    at: HashMap<String, usize>,
}

impl Nodes {
    pub fn insert(&mut self, n: &Node) -> bool {
        if self.at.contains_key(&n.id) {
            return false;
        }
        self.at.insert(n.id.clone(), self.list.len());
        self.list.push(n.clone());
        true
    }

    pub fn get(&self, id: &str) -> Option<&Node> {
        self.at.get(id).map(|i| &self.list[*i])
    }

    pub fn contains(&self, id: &str) -> bool {
        self.at.contains_key(id)
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.at.get(id).copied()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Node> {
        self.list.iter()
    }

    pub fn remove(&mut self, ids: &HashSet<String>) {
        if !ids.is_empty() {
            self.list.retain(|n| !ids.contains(&n.id));
            self.at = (self.list.iter().enumerate())
                .map(|(i, n)| (n.id.clone(), i))
                .collect();
        }
    }
}

impl<'n> FromIterator<&'n Node> for Nodes {
    fn from_iter<I: IntoIterator<Item = &'n Node>>(nodes: I) -> Self {
        let mut out = Self::default();
        nodes.into_iter().for_each(|n| {
            out.insert(n);
        });
        out
    }
}

#[derive(Default)]
pub struct Subgraph {
    pub nodes: Nodes,
    pub edges: Vec<Link>,
    pub roots: Vec<String>,
}

pub type Read<'a> = &'a dyn Fn(&str) -> Option<String>;
type Links = RefCell<HashMap<String, Rc<[Link]>>>;

pub struct Graph<'a> {
    pub catalog: &'a Catalog,
    pub cancel: &'a AtomicBool,
    /// Whether background files make room for others.
    apart: bool,
    read: Read<'a>,
    nodes: RefCell<HashMap<String, Node>>,
    incoming: Links,
    outgoing: Links,
    sources: RefCell<HashMap<String, Rc<Source>>>,
    symbols: RefCell<HashMap<String, Rc<[Node]>>>,
    /// Start of the current phase, and the time it spent reading edges.
    clock: Cell<(Instant, Duration)>,
    phases: RefCell<Vec<(&'static str, Duration, Duration)>>,
}

pub fn callable(kind: &str) -> bool {
    matches!(kind, "method" | "function" | "component" | "constructor")
}

pub fn inherits(e: &Edge) -> bool {
    matches!(e.kind.as_str(), "implements" | "extends")
}

impl<'a> Graph<'a> {
    pub fn new(catalog: &'a Catalog, read: Read<'a>, query: &str, cancel: &'a AtomicBool) -> Self {
        Self {
            catalog,
            cancel,
            apart: !catalog.background().is_empty() && !catalog.asks_for_background(query),
            read,
            nodes: Default::default(),
            incoming: Default::default(),
            outgoing: Default::default(),
            sources: Default::default(),
            symbols: Default::default(),
            clock: Cell::new((Instant::now(), Duration::ZERO)),
            phases: RefCell::default(),
        }
    }

    pub fn check(&self) -> Outcome<()> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled.into());
        }
        Ok(())
    }

    /// Whether a file is shown only if nothing else answers the query.
    pub fn last(&self, file: &str) -> bool {
        self.apart && self.catalog.background().holds(file)
    }

    /// Drop background symbols if others remain.
    fn prefer(&self, rows: &mut Vec<Symbol>) {
        if self.apart && rows.iter().any(|n| !self.last(&n.file)) {
            rows.retain(|n| !self.last(&n.file));
        }
    }

    /// Share one copy of a node that a catalog query returned.
    pub fn adopt(&self, n: Symbol) -> Node {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(known) = nodes.get(&n.id) {
            return known.clone();
        }
        let n = Rc::new(n);
        nodes.insert(n.id.clone(), n.clone());
        n
    }

    pub fn named(&self, name: &str) -> Outcome<Vec<Node>> {
        self.check()?;
        let mut rows = self.catalog.named(name)?;
        self.prefer(&mut rows);
        Ok(rows.into_iter().map(|n| self.adopt(n)).collect())
    }

    /// Ranked search with scores.
    pub fn search(&self, query: &str, limit: usize, kinds: &[&str]) -> Outcome<Vec<(Node, f64)>> {
        self.check()?;
        let filter = Filter {
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            languages: vec![],
        };
        // Leave room for what the background would displace.
        let most = if self.apart { limit * 4 } else { limit };
        let mut rows = self.catalog.search(query, most, &filter)?;
        if self.apart && rows.iter().any(|(n, _)| !self.last(&n.file)) {
            rows.retain(|(n, _)| !self.last(&n.file));
        }
        rows.truncate(limit);
        Ok(rows.into_iter().map(|(n, s)| (self.adopt(n), s)).collect())
    }

    /// All definitions that a possibly qualified name can mean.
    pub fn definitions(&self, symbol: &str) -> Outcome<Rc<[Node]>> {
        self.check()?;
        if let Some(found) = self.symbols.borrow().get(symbol) {
            return Ok(found.clone());
        }
        let (mut rows, _) = symbols::all(self.catalog, symbol)?;
        self.prefer(&mut rows);
        let rows: Rc<[Node]> = rows.into_iter().map(|n| self.adopt(n)).collect();
        self.symbols
            .borrow_mut()
            .insert(symbol.into(), rows.clone());
        Ok(rows)
    }

    pub fn fetch<'i>(&self, ids: impl IntoIterator<Item = &'i str>) -> Outcome<()> {
        let mut missing: Vec<String> = {
            let nodes = self.nodes.borrow();
            ids.into_iter()
                .filter(|id| !nodes.contains_key(*id))
                .map(str::to_owned)
                .collect()
        };
        missing.sort();
        missing.dedup();
        if !missing.is_empty() {
            for (id, n) in self.catalog.get(&missing, self.cancel)? {
                self.nodes.borrow_mut().insert(id, Rc::new(n));
            }
        }
        Ok(())
    }

    pub fn node(&self, id: &str) -> Outcome<Option<Node>> {
        self.fetch([id])?;
        Ok(self.nodes.borrow().get(id).cloned())
    }

    fn side(&self, direction: Direction) -> &Links {
        match direction {
            Direction::Incoming => &self.incoming,
            Direction::Outgoing => &self.outgoing,
        }
    }

    /// End the current phase and start the next.
    pub fn phase(&self, name: &'static str) {
        let (began, reading) = self.clock.get();
        let now = Instant::now();
        let spent = (now - began).saturating_sub(reading);
        self.phases.borrow_mut().push((name, spent, reading));
        self.clock.set((now, Duration::ZERO));
    }

    /// Milliseconds per phase as `[work, edge reads]`.
    pub fn profile(&self) -> serde_json::Value {
        let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
        (self.phases.borrow().iter())
            .map(|(name, work, edges)| (name.to_string(), serde_json::json!([ms(work), ms(edges)])))
            .collect()
    }

    /// Read the edges of many nodes at once.
    pub fn warm<'i>(
        &self,
        ids: impl IntoIterator<Item = &'i str>,
        direction: Direction,
    ) -> Outcome<()> {
        let side = self.side(direction);
        let mut missing: Vec<String> = {
            let known = side.borrow();
            ids.into_iter()
                .filter(|id| !known.contains_key(*id))
                .map(str::to_owned)
                .collect()
        };
        missing.sort();
        missing.dedup();
        for batch in missing.chunks(512) {
            let start = Instant::now();
            let slots = (self.catalog.reader()).edges(batch, direction, self.cancel)?;
            let (began, reading) = self.clock.get();
            self.clock.set((began, reading + start.elapsed()));
            let mut known = side.borrow_mut();
            for (id, edges) in batch.iter().zip(slots) {
                known.insert(id.clone(), edges.into_iter().map(Rc::new).collect());
            }
        }
        Ok(())
    }

    /// Edges by kind, other end, line and column.
    pub fn edges(&self, id: &str, direction: Direction) -> Outcome<Rc<[Link]>> {
        self.warm([id], direction)?;
        Ok(self.side(direction).borrow()[id].clone())
    }

    /// The first edge to each caller or callee.
    pub fn calls(&self, id: &str, direction: Direction) -> Outcome<Vec<Link>> {
        let mut seen = HashSet::from([id]);
        let edges = self.edges(id, direction)?;
        Ok(edges
            .iter()
            .filter(|e| {
                matches!(
                    e.kind.as_str(),
                    "calls" | "references" | "imports" | "instantiates"
                ) && seen.insert(direction.endpoints(e).1)
            })
            .cloned()
            .collect())
    }

    /// Read the callers or callees of many nodes at once.
    pub fn reach<'i>(
        &self,
        ids: impl IntoIterator<Item = &'i str> + Clone,
        direction: Direction,
    ) -> Outcome<()> {
        self.warm(ids.clone(), direction)?;
        let mut links = Vec::new();
        for id in ids {
            links.extend(self.calls(id, direction)?);
        }
        self.fetch(links.iter().map(|e| direction.endpoints(e).1))
    }

    pub fn near(&self, id: &str, direction: Direction) -> Outcome<Vec<(Node, Link)>> {
        self.reach([id], direction)?;
        let nodes = self.nodes.borrow();
        Ok(self
            .calls(id, direction)?
            .into_iter()
            .filter_map(|e| Some((nodes.get(direction.endpoints(&e).1)?.clone(), e)))
            .collect())
    }

    pub fn source(&self, file: &str) -> Outcome<Rc<Source>> {
        self.check()?;
        if let Some(s) = self.sources.borrow().get(file) {
            return Ok(s.clone());
        }
        let source = Rc::new(Source::new((self.read)(file).ok_or(Failure::Changed)?));
        self.sources
            .borrow_mut()
            .insert(file.into(), source.clone());
        Ok(source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_whole_lines() {
        let s = Source::new("one\ntwo\n\nfour".into());
        assert_eq!(s.lines(), 4);
        assert_eq!(s.cut(1, 2), "one\ntwo");
        assert_eq!(s.cut(3, 3), "");
        assert_eq!(s.cut(2, 9), "two\n\nfour");
        assert_eq!(s.cut(5, 9), "");
        assert_eq!(Source::new("a\n".into()).cut(1, 2), "a\n");
    }
}
