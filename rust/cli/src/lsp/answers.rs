// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Answers from the graph. A place that the graph does not know for certain has none.
use super::text::{byte, units, At, Spelling, Text};
use crate::{uri, workspace::Workspace};
use freecg_contracts::{Direction, Edge, Error};
use freecg_overlay::catalog::{Filter, Symbol};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

const MAX_SYMBOLS: usize = 100;
/// An expression that starts further above is not looked at.
const MAX_ABOVE: u32 = 60;

pub enum Failure {
    /// A file was saved while it was read.
    Changed,
    Message(String),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Message(match e {
            Error::Cancelled => "cancelled".into(),
            e => format!("query: {e:?}"),
        })
    }
}

type Outcome<T> = Result<T, Failure>;

/// The declaration that a use is in, its file, and the place and length of the name there.
type Use = (Symbol, Rc<Page>, At, usize);

/// A document that the client has open, by its canonical path.
pub struct Open {
    pub uri: String,
    /// Nothing if the text has odd line ends.
    pub text: Option<Text>,
}

pub type Docs = HashMap<PathBuf, Open>;

/// An indexed file, and where its lines are in the document of the client.
struct Page {
    text: Text,
    uri: String,
    /// Line of the client for each line. `None` for a file without unsaved changes.
    shown: Option<Vec<Option<usize>>>,
}

impl Page {
    fn show(&self, line: usize) -> Option<usize> {
        match &self.shown {
            None => Some(line),
            Some(lines) => lines.get(line).copied().flatten(),
        }
    }

    fn range(&self, at: At, length: usize) -> Option<Value> {
        let line = self.show(at.0)?;
        let row = self.text.line(at.0);
        let end = units(row, at.1 + length);
        Some(
            json!({"start": {"line": line, "character": units(row, at.1)},
            "end": {"line": line, "character": end}}),
        )
    }

    fn location(&self, at: At, length: usize) -> Option<Value> {
        Some(json!({"uri": self.uri, "range": self.range(at, length)?}))
    }
}

pub struct Answers<'a> {
    work: &'a Workspace,
    docs: &'a Docs,
    cancel: &'a AtomicBool,
    pages: RefCell<HashMap<String, Option<Rc<Page>>>>,
}

/// Kind numbers of the protocol.
fn kind(symbol: &Symbol) -> u32 {
    match symbol.kind.as_str() {
        "file" => 1,
        "module" => 2,
        "namespace" => 3,
        "method" => 6,
        "property" => 7,
        "field" => 8,
        "constructor" => 9,
        "enum" => 10,
        "interface" | "trait" | "protocol" => 11,
        "function" | "component" => 12,
        "constant" => 14,
        "enum_member" => 22,
        "struct" | "union" => 23,
        "class" | "type_alias" => 5,
        _ => 13,
    }
}

fn declares(symbol: &Symbol) -> bool {
    !matches!(symbol.kind.as_str(), "import" | "route")
}

/// Links that the source shows. Others were derived from patterns.
fn written(edge: &Edge) -> bool {
    edge.kind != "contains"
        && edge.provenance.is_none()
        && !(edge.metadata.as_deref()).is_some_and(|m| m.contains("\"synthesizedBy\""))
}

fn calls(edge: &Edge) -> bool {
    matches!(edge.kind.as_str(), "calls" | "instantiates")
}

/// The type that a member belongs to.
fn owner(symbol: &Symbol) -> &str {
    let mut parts = symbol.detail.qualified_name.rsplit([':', '.', '#']);
    parts.next();
    parts.find(|p| !p.is_empty()).unwrap_or_default()
}

/// The last part of a name such as `A::b`.
fn short(symbol: &Symbol) -> &str {
    let name = symbol.name.as_str();
    let last = name.rsplit("::").next().unwrap_or(name);
    let last = last.rsplit('.').next().unwrap_or(last);
    match last {
        "" => name,
        last => last,
    }
}

impl<'a> Answers<'a> {
    pub fn new(work: &'a Workspace, docs: &'a Docs, cancel: &'a AtomicBool) -> Self {
        Self {
            work,
            docs,
            cancel,
            pages: RefCell::default(),
        }
    }

    fn page(&self, file: &str) -> Outcome<Option<Rc<Page>>> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled.into());
        }
        if let Some(page) = self.pages.borrow().get(file) {
            return Ok(page.clone());
        }
        // Lines of a notebook are those of its cells.
        let known = self.work.catalog.snapshot().files.contains_key(file);
        let page = if known && !file.ends_with(".ipynb") {
            let source = self.work.source(file).ok_or(Failure::Changed)?;
            let path = self.work.root.join(file);
            let doc = self.docs.get(&path);
            let uri = doc.map_or_else(|| uri::of(&path), |d| d.uri.clone());
            Text::new(&source).and_then(|text| {
                let shown = match doc {
                    None => None,
                    Some(doc) => {
                        let lines = doc.text.as_ref()?.lines_in(&text);
                        let same = doc.text.as_ref()?.len() == text.len()
                            && lines.iter().enumerate().all(|(at, l)| *l == Some(at));
                        (!same).then_some(lines)
                    }
                };
                Some(Rc::new(Page { text, uri, shown }))
            })
        } else {
            None
        };
        self.pages.borrow_mut().insert(file.into(), page.clone());
        Ok(page)
    }

    /// The indexed place of a position in a document of the client.
    fn place(&self, file: &str, position: &Value) -> Outcome<Option<(Rc<Page>, At)>> {
        let number = |key: &str| position[key].as_u64().and_then(|n| usize::try_from(n).ok());
        let (Some(line), Some(column)) = (number("line"), number("character")) else {
            return Ok(None);
        };
        let Some(page) = self.page(file)? else {
            return Ok(None);
        };
        let line = match &page.shown {
            None => Some(line).filter(|l| *l < page.text.len()),
            Some(lines) => lines.iter().position(|l| *l == Some(line)),
        };
        Ok(line.map(|line| {
            let at = (line, byte(page.text.line(line), column));
            (page, at)
        }))
    }

    fn edges(&self, ids: &[String], direction: Direction) -> Outcome<Vec<Edge>> {
        let mut found = Vec::new();
        for batch in ids.chunks(512) {
            let edges = (self.work.catalog.reader()).edges(batch, direction, self.cancel)?;
            found.extend(edges.into_iter().flatten().filter(written));
        }
        Ok(found)
    }

    fn symbols(&self, ids: BTreeSet<&str>) -> Outcome<HashMap<String, Symbol>> {
        let ids: Vec<String> = ids.into_iter().map(str::to_owned).collect();
        Ok(self.work.catalog.get(&ids, self.cancel)?)
    }

    /// Where a declaration has its name, and the length of it.
    fn name(&self, symbol: &Symbol) -> Outcome<Option<(Rc<Page>, At, usize)>> {
        let Some(page) = self.page(&symbol.file)? else {
            return Ok(None);
        };
        if symbol.kind == "file" {
            return Ok(Some((page, (0, 0), 0)));
        }
        let line = (symbol.line as usize).saturating_sub(1);
        let start = (line, byte(page.text.line(line), symbol.column as usize));
        let last = (symbol.detail.end_line as usize).saturating_sub(1);
        let name = short(symbol);
        let spelling = Spelling::of(&symbol.detail.language);
        let found = spelling.declared(&page.text, start, last.max(line), name);
        Ok(Some(match found {
            Some(at) => (page, at, name.len()),
            None => (page, start, 0),
        }))
    }

    fn location(&self, symbol: &Symbol) -> Outcome<Option<Value>> {
        let place = self.name(symbol)?;
        Ok(place.and_then(|(page, at, length)| page.location(at, length)))
    }

    /// Places in a page that links with one start and one target name mean.
    fn uses(
        &self,
        page: &Page,
        edges: &[&Edge],
        target: &Symbol,
        source: &Symbol,
    ) -> Vec<(At, usize)> {
        let name = short(target);
        let spelling = Spelling::of(&source.detail.language);
        let edge = edges[0];
        let Some(line) = edge.line.map(|l| (l as usize).saturating_sub(1)) else {
            // A constant is used somewhere in the declaration.
            let last = source.detail.end_line as usize;
            for line in (source.line as usize).saturating_sub(1)..last.min(page.text.len()) {
                let row = page.text.line(line);
                if row.trim_start().starts_with(['/', '*', '#', '\'']) {
                    continue;
                }
                let mut found = spelling.find(row, name);
                found.retain(|at| spelling.own(row, *at, owner(target)));
                if !found.is_empty() {
                    return found
                        .into_iter()
                        .map(|at| ((line, at), name.len()))
                        .collect();
                }
            }
            return Vec::new();
        };
        let row = page.text.line(line);
        let from = (line, byte(row, edge.column.unwrap_or(0) as usize));
        let found = spelling.named(&page.text, from, name, calls(edge));
        let certain = found.len() == 1
            || found.len() > 1
                && edges.len() >= found.len()
                && edges.iter().all(|e| e.target == edge.target);
        if certain {
            return found.into_iter().map(|at| (at, name.len())).collect();
        }
        // Another name for the target, as after `import { a as b }`.
        let mut chain = spelling.chain(&page.text, from);
        chain.retain(|(_, word)| !spelling.same(word, "new") && !spelling.same(word, "await"));
        match chain.as_slice() {
            [(at, word)] if found.is_empty() && edge.kind != "imports" => vec![(*at, word.len())],
            _ => Vec::new(),
        }
    }

    /// Declarations that the name at a place means.
    fn meant(&self, file: &str, page: &Page, at: At) -> Outcome<Vec<Symbol>> {
        let line = at.0 as u32 + 1;
        let around: Vec<Symbol> = (self.work.catalog.in_file(file)?.into_iter())
            .filter(declares)
            .filter(|n| n.kind == "file" || n.line <= line && line <= n.detail.end_line.max(n.line))
            .collect();
        let under = |place: At, length: usize| {
            place.0 == at.0 && place.1 <= at.1 && at.1 <= place.1 + length
        };
        // The innermost declaration first.
        for symbol in around.iter().rev().filter(|n| n.kind != "file") {
            if let Some((_, place, length)) = self.name(symbol)? {
                if length > 0 && under(place, length) {
                    return Ok(vec![symbol.clone()]);
                }
            }
        }
        let ids: Vec<String> = around.iter().map(|n| n.id.clone()).collect();
        let mut edges = self.edges(&ids, Direction::Outgoing)?;
        edges.retain(|e| e.line.is_none_or(|l| l <= line && line - l <= MAX_ABOVE));
        let targets = self.symbols(edges.iter().map(|e| e.target.as_str()).collect())?;
        // Links by source, start and name of the target.
        let mut groups: BTreeMap<_, Vec<&Edge>> = BTreeMap::new();
        for edge in &edges {
            let Some(target) = targets.get(&edge.target).filter(|t| declares(t)) else {
                continue;
            };
            let key = (
                edge.source.as_str(),
                edge.line,
                edge.column,
                short(target),
                calls(edge),
            );
            groups.entry(key).or_default().push(edge);
        }
        let mut exact: BTreeSet<&str> = BTreeSet::new();
        let mut other: Vec<(&str, At, &Symbol, &Symbol)> = Vec::new();
        for group in groups.values() {
            let Some(source) = around.iter().find(|n| n.id == group[0].source) else {
                continue;
            };
            let target = &targets[&group[0].target];
            for (place, length) in self.uses(page, group, target, source) {
                let ids = group.iter().map(|e| e.target.as_str());
                if under(place, length) {
                    exact.extend(ids);
                } else if place.0 == at.0 {
                    other.extend(ids.map(|id| (id, place, target, source)));
                } else if group[0].line.is_none() {
                    // Another use of the constant further down.
                    let name = short(target);
                    let spelling = Spelling::of(&source.detail.language);
                    let row = page.text.line(at.0);
                    let mut found = spelling.find(row, name);
                    found.retain(|p| spelling.own(row, *p, owner(target)));
                    if found.iter().any(|p| under((at.0, *p), name.len())) {
                        exact.extend(ids);
                    }
                }
            }
        }
        if exact.is_empty() {
            let row = page.text.line(at.0);
            for (id, place, target, source) in other {
                let name = short(target);
                let again = Spelling::of(&source.detail.language).again(row, place.1, name);
                if again.iter().any(|p| under((at.0, *p), name.len())) {
                    exact.insert(id);
                }
            }
            // Two meanings of the same words.
            if exact.len() > 1 {
                exact.clear();
            }
        }
        Ok(exact
            .into_iter()
            .filter_map(|id| targets.get(id).cloned())
            .collect())
    }

    fn at(&self, file: &str, position: &Value) -> Outcome<Vec<Symbol>> {
        match self.place(file, position)? {
            Some((page, at)) => self.meant(file, &page, at),
            None => Ok(Vec::new()),
        }
    }

    pub fn definition(&self, file: &str, position: &Value) -> Outcome<Value> {
        let mut found = Vec::new();
        for symbol in self.at(file, position)? {
            found.extend(self.location(&symbol)?);
        }
        Ok(found.into())
    }

    /// Every use of some declarations, with the declaration that it is in.
    fn incoming(
        &self,
        targets: &[Symbol],
        only_calls: bool,
    ) -> Outcome<Vec<Use>> {
        let ids: Vec<String> = targets.iter().map(|n| n.id.clone()).collect();
        let mut edges = self.edges(&ids, Direction::Incoming)?;
        edges.retain(|e| !only_calls || calls(e));
        let sources = self.symbols(edges.iter().map(|e| e.source.as_str()).collect())?;
        let mut groups: BTreeMap<_, Vec<&Edge>> = BTreeMap::new();
        for edge in &edges {
            let key = (
                &edge.target,
                &edge.source,
                edge.line,
                edge.column,
                calls(edge),
            );
            groups.entry(key).or_default().push(edge);
        }
        let mut found = Vec::new();
        for group in groups.values() {
            let (Some(source), Some(target)) = (
                sources.get(&group[0].source).filter(|s| declares(s)),
                targets.iter().find(|t| t.id == group[0].target),
            ) else {
                continue;
            };
            let Some(page) = self.page(&source.file)? else {
                continue;
            };
            let places = self.uses(&page, group, target, source);
            for (at, length) in &places {
                found.push((source.clone(), page.clone(), *at, *length));
                if !only_calls {
                    let name = short(target);
                    let spelling = Spelling::of(&source.detail.language);
                    for again in spelling.again(page.text.line(at.0), at.1, name) {
                        found.push((source.clone(), page.clone(), (at.0, again), name.len()));
                    }
                }
            }
        }
        Ok(found)
    }

    pub fn references(&self, file: &str, params: &Value) -> Outcome<Value> {
        let targets = self.at(file, &params["position"])?;
        let mut found = BTreeMap::new();
        if params["context"]["includeDeclaration"] != false {
            for target in &targets {
                if let Some((page, at, length)) = self.name(target)? {
                    let place = page.location(at, length);
                    found.insert((target.file.clone(), at), place);
                }
            }
        }
        for (source, page, at, length) in self.incoming(&targets, false)? {
            found.insert((source.file, at), page.location(at, length));
        }
        Ok(found.into_values().flatten().collect())
    }

    pub fn document(&self, file: &str, nested: bool) -> Outcome<Value> {
        let Some(page) = self.page(file)? else {
            return Ok(json!([]));
        };
        let mut found: Vec<(usize, usize, Value)> = Vec::new();
        for symbol in self.work.catalog.in_file(file)? {
            if !declares(&symbol) || symbol.kind == "file" {
                continue;
            }
            let Some((_, at, length)) = self.name(&symbol)? else {
                continue;
            };
            let first = (symbol.line as usize).saturating_sub(1);
            let last = (symbol.detail.end_line as usize)
                .clamp(first + 1, page.text.len().max(first + 1))
                - 1;
            // The end can be on a line that was changed.
            let (Some(start), Some(name)) = (page.show(first), page.range(at, length)) else {
                continue;
            };
            let end = (first..=last).rev().find_map(|l| Some((l, page.show(l)?)));
            let (end, shown) = end.unwrap_or((first, start));
            let column = units(
                page.text.line(first),
                byte(page.text.line(first), symbol.column as usize),
            );
            let range = json!({"start": {"line": start, "character": column},
                "end": {"line": shown, "character": units(page.text.line(end), usize::MAX)}});
            found.push((
                first,
                last,
                match nested {
                    true => json!({"name": symbol.name, "kind": kind(&symbol), "range": range,
                    "selectionRange": name}),
                    false => json!({"name": symbol.name, "kind": kind(&symbol),
                    "location": {"uri": page.uri, "range": range}}),
                },
            ));
        }
        if !nested {
            return Ok(found.into_iter().map(|(_, _, symbol)| symbol).collect());
        }
        // Outer ones first. Each closes those that end before it begins.
        found.sort_by_key(|(first, last, _)| (*first, std::cmp::Reverse(*last)));
        let mut roots = Vec::new();
        let mut open: Vec<(usize, Value)> = Vec::new();
        let close = |open: &mut Vec<(usize, Value)>, roots: &mut Vec<Value>| {
            let Some((_, symbol)) = open.pop() else {
                return;
            };
            match open.last_mut() {
                Some((_, parent)) => match parent["children"].as_array_mut() {
                    Some(list) => list.push(symbol),
                    None => parent["children"] = json!([symbol]),
                },
                None => roots.push(symbol),
            }
        };
        for (first, last, symbol) in found {
            while open
                .last()
                .is_some_and(|(end, _)| *end < last || *end < first || *end == first)
            {
                close(&mut open, &mut roots);
            }
            open.push((last, symbol));
        }
        while !open.is_empty() {
            close(&mut open, &mut roots);
        }
        Ok(roots.into())
    }

    pub fn search(&self, query: &str) -> Outcome<Vec<Value>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let rows = (self.work.catalog).search(query, MAX_SYMBOLS, &Filter::default())?;
        let mut found = Vec::new();
        for (symbol, _) in rows {
            if !declares(&symbol) {
                continue;
            }
            if let Some(location) = self.location(&symbol)? {
                found.push(json!({"name": symbol.name, "kind": kind(&symbol),
                    "location": location, "containerName": owner(&symbol)}));
            }
        }
        Ok(found)
    }

    fn item(&self, symbol: &Symbol) -> Outcome<Option<Value>> {
        let Some((page, at, length)) = self.name(symbol)? else {
            return Ok(None);
        };
        let range = page.range(at, length);
        Ok(range.map(|range| {
            json!({"name": symbol.name, "kind": kind(symbol), "detail": symbol.file,
                "uri": page.uri, "range": range, "selectionRange": range, "data": symbol.id})
        }))
    }

    pub fn callable(&self, file: &str, position: &Value) -> Outcome<Value> {
        let mut found = Vec::new();
        for symbol in self.at(file, position)? {
            if matches!(
                symbol.kind.as_str(),
                "function" | "method" | "constructor" | "class" | "struct" | "component"
            ) {
                found.extend(self.item(&symbol)?);
            }
        }
        Ok(found.into())
    }

    /// Callers of the declaration of an item, or what it calls.
    pub fn hierarchy(&self, item: &Value, incoming: bool) -> Outcome<Value> {
        let id = item["data"].as_str().unwrap_or_default();
        let Some(own) = self.symbols(BTreeSet::from([id]))?.remove(id) else {
            return Ok(json!([]));
        };
        let mut groups: BTreeMap<String, (Symbol, Vec<Value>)> = BTreeMap::new();
        let mut add = |symbol: &Symbol, range: Option<Value>| {
            let group = groups.entry(symbol.id.clone());
            let group = group.or_insert_with(|| (symbol.clone(), Vec::new()));
            group.1.extend(range);
        };
        if incoming {
            for (source, page, at, length) in self.incoming(&[own], true)? {
                add(&source, page.range(at, length));
            }
        } else if let Some(page) = self.page(&own.file)? {
            let edges = self.edges(std::slice::from_ref(&own.id), Direction::Outgoing)?;
            let edges: Vec<&Edge> = edges.iter().filter(|e| calls(e)).collect();
            let targets = self.symbols(edges.iter().map(|e| e.target.as_str()).collect())?;
            for edge in edges {
                if let Some(target) = targets.get(&edge.target) {
                    let places = self.uses(&page, &[edge], target, &own);
                    let range = places.first().and_then(|(at, l)| page.range(*at, *l));
                    add(target, range);
                }
            }
        }
        let key = if incoming { "from" } else { "to" };
        let mut found = Vec::new();
        for (symbol, ranges) in groups.into_values() {
            if let Some(item) = self.item(&symbol)? {
                let mut row = json!({ "fromRanges": ranges });
                row[key] = item;
                found.push(row);
            }
        }
        Ok(found.into())
    }
}
