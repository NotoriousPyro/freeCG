// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lookups that script resolution repeats within one file. The facts depend on
//! that file alone, so they last as long as its decoded form.
use super::{clauses, select, Binding};
use crate::value::{Text, Value};

pub struct Outline {
    /// The first node of kind `file`.
    file: Option<u32>,
    /// Nodes by qualified name, then in source order.
    qualified: Box<[u32]>,
    /// Import nodes with the names they bind, in source order.
    imports: Box<[(u32, Clauses)]>,
    /// Classes with the names after `extends`: a node and a reference.
    parents: Box<[(u32, u32)]>,
    /// Line ranges of the functions that hold a nested function.
    nested: Box<[(u32, Range)]>,
    /// Lines with a reference to a type or value, sorted.
    references: Box<[u64]>,
    /// Whether top-level names stay out of other files.
    pub module: bool,
}

type Range = (u64, u64);
pub(super) type Clauses = Box<[(Text, Text, Binding)]>;

fn list<'a>(file: &'a Value, key: &str) -> &'a [Value] {
    file[key].as_array().map_or(&[], Vec::as_slice)
}

fn qualified(node: &Value) -> Option<&str> {
    node["qualifiedName"].as_str()
}

fn range(node: &Value) -> Option<Range> {
    Some((node["startLine"].as_u64()?, node["endLine"].as_u64()?))
}

/// Functions whose lines hold `node`, by the name before its own.
fn containers<'a>(node: &Value, named: impl Fn(&str) -> Vec<&'a Value>) -> Vec<Range> {
    let parent = qualified(node).and_then(|q| q.rsplit_once("::"));
    let found = parent.map_or(Vec::new(), |(parent, _)| named(parent));
    let (start, end) = (node["startLine"].as_u64(), node["endLine"].as_u64());
    found
        .into_iter()
        .filter(|n| matches!(n["kind"].as_str(), Some("function" | "method")))
        .filter_map(range)
        .filter(|(s, e)| start.is_some_and(|l| l >= *s) && end.is_some_and(|l| l <= *e))
        .collect()
}

impl Outline {
    pub fn new(file: &Value) -> Self {
        let nodes = list(file, "nodes");
        let sites = list(file, "unresolvedReferences");
        let at = |i: usize| i as u32;
        let mut names: Vec<u32> = (0..nodes.len())
            .filter(|i| qualified(&nodes[*i]).is_some())
            .map(at)
            .collect();
        names.sort_by_key(|i| qualified(&nodes[*i as usize]));
        let mut references: Vec<u64> = sites
            .iter()
            .filter(|r| r["referenceKind"] == "references")
            .filter_map(|r| r["line"].as_u64())
            .collect();
        references.sort_unstable();
        references.dedup();
        let class = |site: &Value| {
            let id = &site["fromNodeId"];
            nodes.iter().position(|n| {
                matches!(n["kind"].as_str(), Some("class" | "interface")) && n["id"] == *id
            })
        };
        let mut outline = Self {
            file: nodes.iter().position(|n| n["kind"] == "file").map(at),
            qualified: names.into(),
            imports: nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| n["kind"] == "import")
                .map(|(i, n)| (at(i), clauses(n)))
                .collect(),
            parents: sites
                .iter()
                .enumerate()
                .filter(|(_, r)| r["referenceKind"] == "extends")
                .filter_map(|(i, r)| Some((at(class(r)?), at(i))))
                .collect(),
            nested: Box::default(),
            references: references.into(),
            module: [
                "forwarded",
                "stars",
                "localExports",
                "defaultExport",
                "renamed",
            ]
            .iter()
            .any(|key| !file[*key].is_null())
                || nodes
                    .iter()
                    .any(|n| n["kind"] == "import" || n["isExported"] == true),
        };
        let mut nested = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if node["kind"] == "function" {
                let named = |name: &str| outline.named(file, name).collect();
                nested.extend(
                    containers(node, named)
                        .into_iter()
                        .map(|range| (at(i), range)),
                );
            }
        }
        outline.nested = nested.into();
        outline
    }

    pub(super) fn file<'a>(&self, file: &'a Value) -> Option<&'a Value> {
        Some(&list(file, "nodes")[self.file? as usize])
    }

    /// Nodes with a qualified name, in source order.
    pub(super) fn named<'a>(
        &self,
        file: &'a Value,
        name: &str,
    ) -> impl Iterator<Item = &'a Value> + Clone + use<'a, '_> {
        let nodes = list(file, "nodes");
        let of = |i: &u32| qualified(&nodes[*i as usize]);
        let start = self.qualified.partition_point(|i| of(i) < Some(name));
        let rest = &self.qualified[start..];
        let len = rest.iter().take_while(|i| of(i) == Some(name)).count();
        rest[..len].iter().map(|i| &nodes[*i as usize])
    }

    pub(super) fn declared<'a>(
        &self,
        file: &'a Value,
        name: &str,
    ) -> impl Iterator<Item = &'a Value> + Clone + use<'a, '_> {
        self.named(file, name).filter(|n| n["kind"] != "import")
    }

    /// Import nodes with the names they bind.
    pub(super) fn imports<'a>(
        &'a self,
        file: &'a Value,
    ) -> impl Iterator<Item = (&'a Value, &'a Clauses)> + Clone {
        let nodes = list(file, "nodes");
        self.imports
            .iter()
            .map(|(i, clauses)| (&nodes[*i as usize], clauses))
    }

    /// Imports that bind a local name, with the exported name.
    pub(super) fn bound<'a, 'n>(
        &'a self,
        file: &'a Value,
        local: &'n str,
    ) -> impl Iterator<Item = (&'a Value, &'a str, Binding)> + use<'a, 'n> {
        self.imports(file).filter_map(move |(node, clauses)| {
            let (original, mode) = select(clauses, local)?;
            Some((node, original, mode))
        })
    }

    /// Names after `extends` of the classes or interfaces with a qualified name.
    pub(super) fn parents<'a>(
        &'a self,
        file: &'a Value,
        class: &'a str,
    ) -> impl Iterator<Item = &'a str> {
        let (nodes, sites) = (list(file, "nodes"), list(file, "unresolvedReferences"));
        self.parents
            .iter()
            .filter(move |(node, _)| qualified(&nodes[*node as usize]) == Some(class))
            .filter_map(|(_, site)| sites[*site as usize]["referenceName"].as_str())
    }

    /// Whether a reference to something starts on a line.
    pub(super) fn refers(&self, line: u64) -> bool {
        self.references.binary_search(&line).is_ok()
    }

    /// Whether a function of this file is visible at a line of this file, or
    /// from another file without one.
    pub(super) fn reachable(&self, file: &Value, node: &Value, line: Option<u64>) -> bool {
        let inside = |(start, end): Range| line.is_some_and(|l| (start..=end).contains(&l));
        let nodes = list(file, "nodes");
        let Some(i) = nodes.first().and_then(|first| {
            let first = std::ptr::from_ref(first).addr();
            let offset = std::ptr::from_ref(node).addr().checked_sub(first)?;
            Some(offset / size_of::<Value>()).filter(|i| *i < nodes.len())
        }) else {
            // The node does not come from this file.
            let named = |name: &str| self.named(file, name).collect();
            let found = containers(node, named);
            return found.is_empty() || found.into_iter().any(inside);
        };
        let start = self.nested.partition_point(|(n, _)| (*n as usize) < i);
        let mut found = self.nested[start..]
            .iter()
            .take_while(|(n, _)| *n as usize == i)
            .map(|(_, range)| *range)
            .peekable();
        found.peek().is_none() || found.any(inside)
    }
}
