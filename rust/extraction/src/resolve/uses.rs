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

use super::{nodes, Hit, How, Link};
use crate::files::{FastMap, FastSet};
use crate::value::{json, Value};
use std::fmt::Write;
use std::sync::Arc;

type Place = (u64, u64);

pub(crate) struct Uses {
    /// Declarations by their start: first and last place, the enclosing one, and ID.
    spans: Vec<(Place, Place, Option<usize>, Value)>,
    /// Where the last use was found.
    near: usize,
    sites: Vec<Value>,
    /// The `at` of each site.
    places: Vec<Vec<Value>>,
    /// The last declaration that uses each site.
    last: Vec<usize>,
    known: FastMap<String, usize>,
    key: String,
    /// Site, declaration and line.
    seen: FastSet<(usize, usize, u64)>,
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
                Some((
                    start,
                    end,
                    None,
                    Some(&n["id"]).filter(|id| id.is_string())?.clone(),
                ))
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
            near: 0,
            sites: Vec::new(),
            places: Vec::new(),
            last: Vec::new(),
            known: FastMap::default(),
            key: String::new(),
            seen: FastSet::default(),
        }
    }

    /// The innermost declaration around a place.
    fn around(&self, place: Place) -> Option<usize> {
        self.enclosing(self.spans.partition_point(|s| s.0 <= place), place)
    }

    /// The same if so many declarations start up to the place.
    fn enclosing(&self, before: usize, place: Place) -> Option<usize> {
        let mut at = before.checked_sub(1);
        while let Some(own) = at.filter(|a| self.spans[*a].1 < place) {
            at = self.spans[own].2;
        }
        at
    }

    /// ID of the innermost declaration around a place.
    pub fn owner(&self, place: Place) -> Option<&str> {
        self.around(place).and_then(|at| self.spans[at].3.as_str())
    }

    /// Add a use. `facts` are the keys by which the resolver of the language finds the
    /// scope and meaning of the name. Uses with equal facts have one target. Returns the
    /// site for `again`.
    pub fn add(
        &mut self,
        kind: &str,
        name: &str,
        facts: &[(&str, Value)],
        place: Place,
    ) -> Option<usize> {
        let source = self.around(place)?;
        let key = &mut self.key;
        key.clear();
        key.extend([kind, " ", name]);
        for (_, value) in facts {
            // A `String` takes all of it.
            let _ = write!(key, " {value}");
        }
        let next = self.sites.len();
        let site = self.known.get(key).copied().unwrap_or(next);
        if site == next {
            self.known.insert(key.clone(), next);
            let id = self.spans[source].3.clone();
            let mut value = json!({"fromNodeId": id, "referenceName": name,
                "referenceKind": kind, "line": place.0, "column": place.1, "at": []});
            for (key, fact) in facts {
                value[*key] = fact.clone();
            }
            self.sites.push(value);
            self.places.push(Vec::new());
            self.last.push(usize::MAX);
        }
        self.again(site, place);
        Some(site)
    }

    /// Add another use with the facts of a site.
    pub fn again(&mut self, site: usize, place: Place) {
        // Most uses are in the declaration of the one before.
        let starts = |at: usize| self.spans.get(at).is_some_and(|s| s.0 <= place);
        if !starts(self.near) || starts(self.near + 1) {
            let before = self.spans.partition_point(|s| s.0 <= place);
            self.near = before.saturating_sub(1);
        }
        let before = self.near + usize::from(starts(self.near));
        let Some(source) = self.enclosing(before, place) else {
            return;
        };
        if !self.seen.insert((site, source, place.0)) {
            return;
        }
        let id = &self.spans[source].3;
        let at = &mut self.places[site];
        let last = std::mem::replace(&mut self.last[site], source);
        if self.spans.get(last).is_none_or(|own| own.3 != *id) {
            at.push(id.clone());
        }
        at.extend([place.0.into(), place.1.into()]);
    }

    pub fn finish(mut self, file: &mut Value) {
        if self.sites.is_empty() {
            return;
        }
        for (site, places) in self.sites.iter_mut().zip(self.places) {
            site["at"] = places.into();
        }
        match file["uses"].as_array_mut() {
            Some(list) => list.extend(self.sites),
            None => file["uses"] = self.sites.into(),
        }
    }
}

/// Whether a site is from `file["uses"]`.
pub(super) fn is_use(site: &Value) -> bool {
    site["at"].is_array()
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

/// Confidence, strategy and kind of a link.
type Key = (u64, &'static str, &'static str);

/// What the edges of a file have so far.
#[derive(Default)]
pub(super) struct Seen<'a> {
    /// IDs of the file. Those of a site would keep all its text.
    pub ids: FastMap<&'a str, &'a Value>,
    /// Source, target and line.
    pub places: FastSet<(Value, Value, u64)>,
    hows: Vec<(Key, Arc<How>)>,
}

/// Links to a constant of the same file, one per declaration that uses it and without a
/// line. The extractor of C# makes the same ones.
fn constant(site: &Value, target: &Value, seen: &mut Seen<'_>, out: &mut Vec<Link>) {
    if !target.as_str().is_some_and(|id| seen.ids.contains_key(id)) {
        return;
    }
    let how = Arc::new(How {
        kind: "references".into(),
        metadata: json!({"valueRef": true}),
        provenance: Value::Null,
    });
    for part in site["at"].as_array().into_iter().flatten() {
        let Some(id) = part.as_str().filter(|_| part != target) else {
            continue;
        };
        let source = seen.ids.get(id).copied().unwrap_or(part);
        // No other link has line 0.
        if seen.places.insert((source.clone(), target.clone(), 0)) {
            out.push(Link {
                source: source.clone(),
                target: target.clone(),
                line: Value::Null,
                column: Value::Null,
                how: how.clone(),
            });
        }
    }
}

/// Edges of one site of `file["uses"]`, except where one from the same source to the same
/// target is already on the line.
pub(super) fn edges(site: &Value, hit: Hit<'_>, seen: &mut Seen<'_>, out: &mut Vec<Link>) {
    let target = &hit.node["id"];
    let Some(kind) = hit.node["kind"].as_str().filter(|_| target.is_string()) else {
        return;
    };
    if kind == "constant" && hit.node["language"] == "vbnet" {
        return constant(site, target, seen, out);
    }
    let called = matches!(kind, "function" | "method");
    let lean = hit.node["language"] == "lean";
    let sql = hit.node["language"] == "sql";
    // A script that runs another one calls its file.
    let script =
        kind == "file" && matches!(hit.node["language"].as_str(), Some("powershell" | "bash"));
    let value = matches!(hit.node["language"].as_str(), Some("hcl" | "terraform"))
        || matches!(hit.node["language"].as_str(), Some("powershell" | "bash")) && kind != "file";
    let elisp = hit.node["language"] == "elisp";
    let elixir = hit.node["language"] == "elixir";
    let haskell = hit.node["language"] == "haskell";
    let perl = hit.node["language"] == "perl";
    // A module of Ruby or Perl is a type without instances.
    let is_type = matches!(
        kind,
        "class" | "struct" | "interface" | "enum" | "trait" | "protocol" | "type_alias" | "union"
    ) || kind == "module"
        && (elixir || haskell || perl || hit.node["language"] == "ruby");
    let kind = match site["referenceKind"].as_str() {
        // A property of Objective-C with a written accessor.
        // Fields and constructors of Lean are functions.
        Some("implements") if elixir || haskell || elisp => "implements",
        Some("extends") if is_type => "extends",
        Some("calls") if script => "calls",
        Some("calls") if called || lean && matches!(kind, "field" | "enum_member") => "calls",
        Some("calls") if kind == "property" && hit.node["language"] == "objc" => "calls",
        // A constructor of Haskell belongs to a type.
        Some("instantiates") if haskell && kind == "enum_member" => "instantiates",
        // An attribute of a class of Perl is read by a method.
        Some("calls") if perl && matches!(kind, "property" | "constant") => "calls",
        Some("imports") if perl && kind == "constant" => "imports",
        Some("calls") if haskell && kind == "field" => "calls",
        Some("imports") if haskell => "imports",
        Some("calls" | "instantiates")
            if !lean && !sql && !elixir && !haskell && matches!(kind, "class" | "struct") =>
        {
            "instantiates"
        }
        Some("instantiates") if perl && is_type => "instantiates",
        Some("decorates") if is_type => "decorates",
        Some("imports") if called || is_type || value || kind == "file" => "imports",
        // The links to values and modules are left out to keep the graph small.
        _ if called || is_type || lean || sql || haskell || elisp || perl || value => "references",
        _ => return,
    };
    let key = (hit.confidence.to_bits(), hit.strategy, kind);
    let shared = seen.hows.iter().position(|(known, _)| *known == key);
    let shared = shared.unwrap_or_else(|| {
        let how = How {
            kind: kind.into(),
            metadata: json!({"confidence": hit.confidence, "resolvedBy": hit.strategy}),
            provenance: Value::Null,
        };
        seen.hows.push((key, how.into()));
        seen.hows.len() - 1
    });
    let how = seen.hows[shared].1.clone();
    let mut source = &Value::Null;
    let mut line = None;
    for part in site["at"].as_array().into_iter().flatten() {
        if let Some(id) = part.as_str() {
            source = seen.ids.get(id).copied().unwrap_or(part);
            continue;
        }
        let Some(number) = part.as_u64() else {
            continue;
        };
        let Some(row) = line.take() else {
            line = Some(number);
            continue;
        };
        if seen.places.insert((source.clone(), target.clone(), row)) {
            out.push(Link {
                source: source.clone(),
                target: target.clone(),
                line: row.into(),
                column: number.into(),
                how: how.clone(),
            });
        }
    }
}

#[cfg(test)]
#[path = "uses/more_tests.rs"]
mod more_tests;
#[cfg(test)]
pub(super) mod tests;
