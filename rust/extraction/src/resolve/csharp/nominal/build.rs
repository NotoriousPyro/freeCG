// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one file, read from its syntax tree.
//!
//! `file["nominal"]` holds two tables whose rows refer to each other by index.
//! `defs` are declarations with short keys, all optional:
//! - `n` name, `k` kind, `l` line and column of the graph node, `p` owner;
//! - `g` generic parameters with bounds, `b` base types, `e` extended type,
//!   `c` number of leading base types that pass on code;
//! - `a` parameters as [name, type, flags, label], `r` result, `t` type or value of
//!   a variable, `s` static, `o` override, `h` hidden outside the file, `m` more
//!   parts may exist, `f` private to the file, `q` requirement of a protocol,
//!   `y` asynchronous, `z` chosen last, `u` an extension without a name of its own,
//!   `i` name of the graph node if it differs, `x` a module of VB.NET.
//!
//! `rows` are types and expressions. The first element is the operation, see
//! `Index::compute`. Row zero is unknown. Equal rows are shared.
//!
//! Sites get `row`, the call, name or type that they refer to. A place that no reference
//! names becomes one of `file["uses"]`.

use crate::resolve::uses::Uses;
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Flags of a parameter.
pub(in crate::resolve) const OPTIONAL: u64 = 1;
pub(in crate::resolve) const VARIADIC: u64 = 2;
pub(in crate::resolve) const RECEIVER: u64 = 4;
/// Given by name only.
pub(in crate::resolve) const NAMED: u64 = 8;

/// Position, group of site kinds, and spelling with the row it denotes.
type Sites<'s> = HashMap<(u64, u64, &'static str), Vec<(&'s str, usize)>>;

pub(in crate::resolve) struct Builder<'s> {
    pub src: &'s str,
    lines: Vec<usize>,
    pub rows: Vec<Value>,
    seen: HashMap<String, usize>,
    pub defs: Vec<Value>,
    /// Innermost declaration around the current node.
    pub def: Option<usize>,
    /// Local names, innermost last. Row zero hides an outer name.
    pub env: Vec<(&'s str, usize)>,
    pub sites: Sites<'s>,
}

pub(in crate::resolve) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk())
        .filter(|n| !n.kind().ends_with("comment"))
        .collect()
}

pub(in crate::resolve) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// Whether a direct child, also an unnamed one, has this kind.
pub(in crate::resolve) fn has(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|n| n.kind() == kind)
}

pub(in crate::resolve) fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    node.children_by_field_name(name, &mut node.walk())
        .collect()
}

pub(in crate::resolve) fn parse(language: &str, src: &str) -> Option<tree_sitter::Tree> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&codegraph_kernel::grammar_for(language)?)
        .ok()?;
    parser.parse(src, None)
}

/// Last segment of a site name without generic arguments and calls.
fn tail(name: &str) -> &str {
    let mut end = name.len();
    let mut depth = 0;
    for (at, c) in name.char_indices().rev() {
        match c {
            '>' | ')' | ']' => depth += 1,
            '<' | '(' | '[' => {
                depth -= 1;
                if depth == 0 {
                    end = at;
                }
            }
            c if depth == 0 && c != '_' && c != '$' && !c.is_alphanumeric() => {
                return name[at + c.len_utf8()..end].trim()
            }
            _ => {}
        }
    }
    name[..end].trim()
}

impl<'s> Builder<'s> {
    pub fn new(src: &'s str) -> Self {
        Self {
            src,
            lines: std::iter::once(0)
                .chain(src.match_indices('\n').map(|(at, _)| at + 1))
                .collect(),
            rows: vec![Value::Null],
            seen: HashMap::new(),
            defs: Vec::new(),
            def: None,
            env: Vec::new(),
            sites: Sites::new(),
        }
    }

    pub fn text(&self, node: Node<'_>) -> &'s str {
        self.src[node.byte_range()].trim_matches(['@', '`'])
    }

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

    /// A row that is filled in later, so that its parts can refer to it.
    pub fn reserve(&mut self) -> usize {
        self.rows.push(Value::Null);
        self.rows.len() - 1
    }

    /// Reserve a site in visiting order, outer calls first.
    pub fn site(
        &mut self,
        node: Node<'_>,
        kind: &'static str,
        name: &'s str,
    ) -> impl Fn(&mut Self, usize) {
        let place = self.position(node);
        let key = (place.0, place.1, kind);
        let rows = self.sites.entry(key).or_default();
        let at = rows.len();
        rows.push((name, 0));
        move |builder, row| {
            if let Some(rows) = builder.sites.get_mut(&key) {
                rows[at].1 = row;
            }
        }
    }

    pub fn define(&mut self, name: &str, kind: &str, at: Node<'_>) -> usize {
        let (line, column) = self.position(at);
        let mut def = json!({"n":name, "k":kind, "l":[line, column]});
        if let Some(owner) = self.def {
            def["p"] = owner.into();
        }
        self.defs.push(def);
        self.defs.len() - 1
    }

    /// Run inside a declaration. Local names of the outside stay visible.
    pub fn within<T>(&mut self, def: usize, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = self.def.replace(def);
        let result = self.block(run);
        self.def = outer;
        result
    }

    pub fn block<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let depth = self.env.len();
        let result = run(self);
        self.env.truncate(depth);
        result
    }

    pub fn local(&self, name: &str) -> Option<usize> {
        let found = self.env.iter().rev().find(|(n, _)| *n == name);
        found.map(|(_, row)| *row)
    }

    /// The value of a variable with this declared type.
    pub fn value(&mut self, ty: usize) -> usize {
        match ty {
            0 => 0,
            _ => self.add(json!(["v", ty])),
        }
    }

    pub fn finish(self, file: &mut Value) {
        let mut used: HashMap<(u64, u64, String), usize> = HashMap::new();
        let mut taken = HashSet::new();
        let sites = file["unresolvedReferences"].as_array_mut();
        for site in sites.into_iter().flatten() {
            let (Some(line), Some(column), Some(name)) = (
                site["line"].as_u64(),
                site["column"].as_u64(),
                site["referenceName"].as_str(),
            ) else {
                continue;
            };
            let kind = match site["referenceKind"].as_str() {
                Some("calls" | "instantiates") => "call",
                Some("imports") => "import",
                _ => "name",
            };
            let Some(rows) = self.sites.get(&(line, column, kind)) else {
                continue;
            };
            let own = tail(name);
            let rows: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.0.is_empty() || r.0 == own)
                .map(|(at, r)| (at, r.1))
                .collect();
            let nth = used.entry((line, column, name.to_owned())).or_default();
            // Some extractors visit a node twice.
            let row = rows.get(*nth % rows.len().max(1)).copied();
            *nth += 1;
            if let Some((at, row)) = row.filter(|row| row.1 != 0) {
                site["row"] = row.into();
                taken.insert((line, column, kind, at));
            }
        }
        let mut uses = Uses::new(file);
        let mut rest: Vec<_> = self.sites.into_iter().collect();
        rest.sort();
        for ((line, column, kind), rows) in rest {
            let reference = match kind {
                "call" => "calls",
                "name" => "references",
                _ => continue,
            };
            for (at, (name, row)) in rows.into_iter().enumerate() {
                if row != 0 && !taken.contains(&(line, column, kind, at)) {
                    uses.add(reference, name, &[("row", row.into())], (line, column));
                }
            }
        }
        uses.finish(file);
        file["nominal"] = json!({"defs":self.defs, "rows":self.rows});
    }
}
