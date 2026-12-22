// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Rows and sites that the fact readers of C, PHP and Ruby share.

use super::super::uses::Uses;
use crate::value::Value;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Written names at one place, with their rows.
type Names<'s> = Vec<(&'s str, usize)>;

/// Equal rows are stored once. Row zero is unknown.
pub(in crate::resolve) struct Table<'s> {
    pub src: &'s str,
    lines: Vec<usize>,
    pub rows: Vec<Value>,
    seen: HashMap<String, usize>,
    sites: HashMap<(u64, u64, &'static str), Names<'s>>,
    /// Sites that a reference of the kernel has.
    taken: HashSet<(u64, u64, &'static str, usize)>,
    /// Names at places that the kernel does not report.
    marks: Vec<(u64, u64, &'static str, &'s str, usize)>,
}

/// A reserved place for the row of a site.
#[derive(Clone, Copy)]
pub(in crate::resolve) struct Site(u64, u64, &'static str, usize);

pub(in crate::resolve) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

pub(in crate::resolve) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// Whether the name of a site ends with `own`, apart from template arguments.
fn spells(name: &str, own: &str) -> bool {
    name.rmatch_indices(own).any(|(at, _)| {
        let tail = &name[at + own.len()..];
        !name[..at].ends_with(|c: char| c == '_' || c.is_alphanumeric())
            && (tail.is_empty() || tail.starts_with('<') || tail.starts_with("::<"))
    })
}

impl<'s> Table<'s> {
    pub fn new(src: &'s str) -> Self {
        Self {
            src,
            lines: std::iter::once(0)
                .chain(src.match_indices('\n').map(|(at, _)| at + 1))
                .collect(),
            rows: vec![Value::Null],
            seen: HashMap::new(),
            sites: HashMap::new(),
            taken: HashSet::new(),
            marks: Vec::new(),
        }
    }

    pub fn text(&self, node: Node<'_>) -> &'s str {
        &self.src[node.byte_range()]
    }

    /// One-based line and UTF-16 column, as in graph nodes.
    pub fn position(&self, node: Node<'_>) -> (u64, u64) {
        let row = node.start_position().row;
        let before = &self.src[self.lines[row]..node.start_byte()];
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.encode_utf16().count()
        };
        (row as u64 + 1, column as u64)
    }

    pub fn add(&mut self, row: Value) -> usize {
        let next = self.rows.len();
        let index = *self.seen.entry(row.to_string()).or_insert(next);
        if index == next {
            self.rows.push(row);
        }
        index
    }

    /// Reserve a site in visiting order. Its row is filled in later.
    pub fn site(&mut self, node: Node<'_>, kind: &'static str, name: &'s str) -> Site {
        let (line, column) = self.position(node);
        let rows = self.sites.entry((line, column, kind)).or_default();
        rows.push((name, 0));
        Site(line, column, kind, rows.len() - 1)
    }

    pub fn fill(&mut self, Site(line, column, kind, at): Site, row: usize) {
        if let Some(rows) = self.sites.get_mut(&(line, column, kind)) {
            rows[at].1 = row;
        }
    }

    /// Give all sites at a place the same row.
    pub fn replace(&mut self, node: Node<'_>, kind: &'static str, row: usize) {
        let (line, column) = self.position(node);
        self.sites.insert((line, column, kind), vec![("", row)]);
    }

    /// A name whose kind of reference is `kind`.
    pub fn mark(&mut self, node: Node<'_>, kind: &'static str, name: &'s str, row: usize) {
        if row != 0 && !name.is_empty() {
            let (line, column) = self.position(node);
            self.marks.push((line, column, kind, name, row));
        }
    }

    /// Make `file["uses"]` of the marks, and of the sites that `assign` left over.
    pub fn uses(&self, file: &mut Value, key: &str, kind: impl Fn(&str) -> Option<&'static str>) {
        let mut all = self.marks.clone();
        for (&(line, column, own), rows) in &self.sites {
            let Some(kind) = kind(own) else { continue };
            for (at, &(name, row)) in rows.iter().enumerate() {
                let taken = self.taken.contains(&(line, column, own, at));
                if row != 0 && !name.is_empty() && !taken {
                    all.push((line, column, kind, name, row));
                }
            }
        }
        all.sort_unstable();
        all.dedup();
        let mut uses = Uses::new(file);
        for (line, column, kind, name, row) in all {
            uses.add(kind, name, &[(key, row.into())], (line, column));
        }
        uses.finish(file);
    }

    /// Store the row of every site under `key`. Chained calls share a position,
    /// and both walks visit the outer one first.
    pub fn assign(&mut self, file: &mut Value, key: &str, kind: impl Fn(&str) -> &'static str) {
        let mut used: HashMap<_, usize> = HashMap::new();
        let sites = file["unresolvedReferences"].as_array_mut();
        for site in sites.into_iter().flatten() {
            let (Some(line), Some(column), Some(name), Some(own)) = (
                site["line"].as_u64(),
                site["column"].as_u64(),
                site["referenceName"].as_str(),
                site["referenceKind"].as_str().map(&kind),
            ) else {
                continue;
            };
            let Some(rows) = self.sites.get(&(line, column, own)) else {
                continue;
            };
            let nth = used
                .entry((line, column, own, name.to_owned()))
                .or_default();
            let row = rows
                .iter()
                .enumerate()
                .filter(|(_, (own, _))| own.is_empty() || spells(name, own))
                .nth(*nth);
            *nth += 1;
            if let Some((at, (_, row))) = row.filter(|(_, (_, row))| *row != 0) {
                self.taken.insert((line, column, own, at));
                site[key] = (*row).into();
            }
        }
    }
}
