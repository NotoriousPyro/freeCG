// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Uses of types and functions that the extractors do not report as references, such as
//! casts, type arguments, annotations, `Type.member` and calls in an initializer.
//!
//! `file["uses"]` has a site per name and scope, so that a name is looked up once however
//! often it is written. `at` lists its places: the ID of a declaration, then line and
//! column of each use in it. A use without a certain target is dropped, not kept as an
//! unresolved reference. A graph has one such edge per source, target and line.

use super::{nodes, Hit, Link};
use crate::files::FastSet;
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

type Place = (u64, u64);

pub(crate) struct Uses {
    /// Declarations by their start: first and last place, the enclosing one, and ID.
    spans: Vec<(Place, Place, Option<usize>, String)>,
    sites: Vec<Value>,
    known: HashMap<String, usize>,
    /// Site, declaration and line.
    seen: HashSet<(usize, usize, u64)>,
}

impl Uses {
    pub fn new(file: &Value) -> Self {
        let place =
            |n: &Value, line: &str, column: &str| Some((n[line].as_u64()?, n[column].as_u64()?));
        let mut spans: Vec<_> = nodes(file)
            .filter(|n| n["kind"] != "import" && n["kind"] != "route")
            .filter_map(|n| {
                let start = place(n, "startLine", "startColumn")?;
                let end = place(n, "endLine", "endColumn")?;
                let whole = n["kind"] == "file";
                let start = if whole { (0, 0) } else { start };
                let end = if whole { (u64::MAX, 0) } else { end };
                Some((start, end, None, n["id"].as_str()?.to_owned()))
            })
            .collect();
        // Outer declarations first.
        spans.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        let mut open: Vec<usize> = Vec::new();
        for at in 0..spans.len() {
            while open.last().is_some_and(|o| spans[*o].1 < spans[at].1) {
                open.pop();
            }
            spans[at].2 = open.last().copied();
            open.push(at);
        }
        Self {
            spans,
            sites: Vec::new(),
            known: HashMap::new(),
            seen: HashSet::new(),
        }
    }

    /// The innermost declaration around a place.
    fn around(&self, place: Place) -> Option<usize> {
        let mut at = self.spans.partition_point(|s| s.0 <= place).checked_sub(1);
        while let Some(own) = at.filter(|a| self.spans[*a].1 < place) {
            at = self.spans[own].2;
        }
        at
    }

    /// ID of the innermost declaration around a place.
    pub fn owner(&self, place: Place) -> Option<&str> {
        self.around(place).map(|at| self.spans[at].3.as_str())
    }

    /// Add a use. `facts` are the keys by which the resolver of the language finds the
    /// scope and meaning of the name. Uses with equal facts have one target.
    pub fn add(&mut self, kind: &str, name: &str, facts: &[(&str, Value)], place: Place) {
        let Some(source) = self.around(place) else {
            return;
        };
        let mut key = format!("{kind} {name}");
        for (_, value) in facts {
            key.push(' ');
            key.push_str(&value.to_string());
        }
        let next = self.sites.len();
        let site = *self.known.entry(key).or_insert(next);
        if !self.seen.insert((site, source, place.0)) {
            return;
        }
        let id = &self.spans[source].3;
        if site == next {
            let mut value = json!({"fromNodeId": id, "referenceName": name,
                "referenceKind": kind, "line": place.0, "column": place.1, "at": []});
            for (key, fact) in facts {
                value[*key] = fact.clone();
            }
            self.sites.push(value);
        }
        if let Some(at) = self.sites[site]["at"].as_array_mut() {
            let last = at.iter().rfind(|v| v.is_string());
            if last.is_none_or(|v| v != id) {
                at.push(id.as_str().into());
            }
            at.extend([place.0.into(), place.1.into()]);
        }
    }

    pub fn finish(self, file: &mut Value) {
        if self.sites.is_empty() {
            return;
        }
        match file["uses"].as_array_mut() {
            Some(list) => list.extend(self.sites),
            None => file["uses"] = self.sites.into(),
        }
    }
}

/// Whether a site is from `file["uses"]`.
pub(super) fn is_use(site: &Value) -> bool {
    !site["at"].is_null()
}

/// Letters with six bits each, the last of a number first.
fn letters(mut n: u64, out: &mut String) {
    while n >= 32 {
        out.push(char::from(64 + (n % 32) as u8));
        n /= 32;
    }
    out.push(char::from(32 + n as u8));
}

fn numbers(text: &str) -> impl Iterator<Item = u64> + '_ {
    let mut bytes = text.bytes();
    std::iter::from_fn(move || {
        let (mut n, mut unit) = (0u64, 1u64);
        loop {
            let byte = bytes.next()?;
            n = n.wrapping_add(u64::from(byte % 32).wrapping_mul(unit));
            if byte < 64 {
                return Some(n);
            }
            unit = unit.wrapping_mul(32);
        }
    })
}

/// The places of all uses as short texts. Large files have so many that as a list
/// they take most of the memory. A text has a number for each declaration, which is
/// its position among the nodes, how many places follow, and their lines and columns.
/// The time of the extraction goes, since nothing reads it.
pub fn compact(file: &mut Value) {
    for node in file["nodes"].as_array_mut().into_iter().flatten() {
        if let Some(node) = node.as_object_mut() {
            node.remove("updatedAt");
        }
    }
    let ids: HashMap<String, u64> = (nodes(file).zip(0..))
        .filter_map(|(n, at)| Some((n["id"].as_str()?.to_owned(), at)))
        .collect();
    let short = |at: &Value| {
        let at = at.as_array()?;
        let mut out = String::new();
        let mut rest = at.as_slice();
        while let Some((id, places)) = rest.split_first() {
            let len = places.iter().take_while(|v| v.is_u64()).count();
            letters(*ids.get(id.as_str()?)?, &mut out);
            letters((len % 2 == 0).then_some(len as u64 / 2)?, &mut out);
            for n in &places[..len] {
                letters(n.as_u64()?, &mut out);
            }
            rest = &places[len..];
        }
        Some(Value::from(out))
    };
    let mut uses = file["uses"].take();
    for site in uses.as_array_mut().into_iter().flatten() {
        if let Some(at) = short(&site["at"]) {
            site["at"] = at;
        }
    }
    if uses.is_null() {
        if let Some(file) = file.as_object_mut() {
            file.remove("uses");
        }
    } else {
        file["uses"] = uses;
    }
}

/// Source, line and column of each place of a site.
fn places<'a>(file: &'a Value, site: &'a Value) -> Vec<(&'a Value, u64, u64)> {
    let mut found = Vec::new();
    if let Some(text) = site["at"].as_str() {
        let mut numbers = numbers(text);
        while let (Some(node), Some(count)) = (numbers.next(), numbers.next()) {
            let source = &file["nodes"][node as usize]["id"];
            for _ in 0..count {
                if let (Some(line), Some(column)) = (numbers.next(), numbers.next()) {
                    found.push((source, line, column));
                }
            }
        }
        return found;
    }
    let mut source = &Value::Null;
    let mut line = None;
    for part in site["at"].as_array().into_iter().flatten() {
        if part.is_string() {
            source = part;
            continue;
        }
        let Some(number) = part.as_u64() else {
            continue;
        };
        match line.take() {
            Some(line) => found.push((source, line, number)),
            None => line = Some(number),
        }
    }
    found
}

/// Source, target and line of an edge.
pub(super) fn place(edge: &Link) -> Option<(Value, Value, u64)> {
    let text = |id: &Value| id.is_string().then(|| id.clone());
    Some((
        text(&edge.source)?,
        text(&edge.target)?,
        edge.line.as_u64()?,
    ))
}

/// What the edges of a file have so far.
#[derive(Default)]
pub(super) struct Seen {
    /// Source, target and line.
    pub places: FastSet<(Value, Value, u64)>,
    /// Metadata by confidence and strategy.
    metadata: Vec<((u64, &'static str), Arc<Value>)>,
}

/// Edges of one site of `file["uses"]`, except where one from the same source to the same
/// target is already on the line.
pub(super) fn edges(
    file: &Value,
    site: &Value,
    hit: Hit<'_>,
    seen: &mut Seen,
    out: &mut Vec<Link>,
) {
    let target = &hit.node["id"];
    let Some(kind) = hit.node["kind"].as_str().filter(|_| target.is_string()) else {
        return;
    };
    let called = matches!(kind, "function" | "method");
    let lean = hit.node["language"] == "lean";
    // A module of Ruby is a type without instances.
    let is_type = matches!(
        kind,
        "class" | "struct" | "interface" | "enum" | "trait" | "protocol" | "type_alias" | "union"
    ) || kind == "module" && hit.node["language"] == "ruby";
    let kind = match site["referenceKind"].as_str() {
        // A property of Objective-C with a written accessor.
        // Fields and constructors of Lean are functions.
        Some("calls") if called || lean && matches!(kind, "field" | "enum_member") => "calls",
        Some("calls") if kind == "property" && hit.node["language"] == "objc" => "calls",
        Some("calls" | "instantiates") if !lean && matches!(kind, "class" | "struct") => {
            "instantiates"
        }
        Some("decorates") if is_type => "decorates",
        Some("imports") if called || is_type || kind == "file" => "imports",
        // The links to values and modules are left out to keep the graph small.
        _ if called || is_type || lean => "references",
        _ => return,
    };
    let kind = Value::from(kind);
    let how = (hit.confidence.to_bits(), hit.strategy);
    let shared = seen.metadata.iter().position(|(known, _)| *known == how);
    let shared = shared.unwrap_or_else(|| {
        let new = json!({"confidence": hit.confidence, "resolvedBy": hit.strategy});
        seen.metadata.push((how, new.into()));
        seen.metadata.len() - 1
    });
    let metadata = seen.metadata[shared].1.clone();
    for (source, row, number) in places(file, site) {
        if seen.places.insert((source.clone(), target.clone(), row)) {
            out.push(Link {
                source: source.clone(),
                target: target.clone(),
                kind: kind.clone(),
                line: row.into(),
                column: number.into(),
                metadata: metadata.clone(),
                provenance: Value::Null,
            });
        }
    }
}

#[cfg(test)]
#[path = "uses/more_tests.rs"]
mod more_tests;
#[cfg(test)]
pub(super) mod tests;
