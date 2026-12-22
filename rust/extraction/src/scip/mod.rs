// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Optional compiler evidence. Keep binding separate from the wire format and storage.
pub mod wire;

use freecg_contracts::{Edge, Error, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use wire::Document;

#[derive(Default)]
pub struct Overlay {
    pub hashes: BTreeMap<String, String>,
    pub definitions: BTreeMap<String, Definition>,
    pub external: BTreeMap<(String, String, String), External>,
    pub edges: Vec<Edge>,
}
pub struct Definition {
    pub path: String,
    pub id: String,
    pub kind: String,
}
pub struct External {
    pub id: String,
    pub first_line: u32,
    pub count: u64,
}

#[derive(PartialEq, Eq, Debug)]
enum Shape {
    Method,
    Type,
    Term,
}

fn descriptor(symbol: &str) -> Option<(&str, Shape)> {
    if symbol.starts_with("local ") {
        return None;
    }
    let (body, shape) = if symbol.ends_with(").") {
        (symbol.rsplit_once('(')?.0, Shape::Method)
    } else if let Some(s) = symbol.strip_suffix('#') {
        (s, Shape::Type)
    } else {
        (symbol.strip_suffix('.')?, Shape::Term)
    };
    let name = if let Some(prefix) = body.strip_suffix('`') {
        prefix.rsplit_once('`')?.1
    } else {
        body.rsplit(['/', '#', '.', '`', ' ']).next()?
    };
    (!name.is_empty()).then_some((name, shape))
}

struct Site<'a> {
    path: &'a str,
    id: &'a str,
    kind: &'a str,
    name: &'a str,
    start: u32,
    end: u32,
}
impl<'a> Site<'a> {
    fn from(path: &'a str, n: &'a Value) -> Option<Self> {
        Some(Self {
            path,
            id: n["id"].as_str()?,
            kind: n["kind"].as_str()?,
            name: n["name"].as_str()?,
            start: n["startLine"].as_u64()?.try_into().ok()?,
            end: n["endLine"].as_u64()?.try_into().ok()?,
        })
    }
    fn contains(&self, line: u32) -> bool {
        self.start <= line
            && line <= self.end
            && matches!(
                self.kind,
                "function"
                    | "method"
                    | "property"
                    | "constant"
                    | "variable"
                    | "class"
                    | "struct"
                    | "interface"
                    | "trait"
                    | "protocol"
                    | "enum"
                    | "component"
            )
    }
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Later documents replace earlier ones with the same path. The first
/// definition in UTF-16 path order wins, including a failed binding.
pub fn bind(
    files: &BTreeMap<String, Value>,
    docs: &[Document],
    cancel: &AtomicBool,
) -> Result<Overlay> {
    let mut result = Overlay::default();
    let mut suffixes: HashMap<String, Vec<&str>> = HashMap::new();
    for path in files.keys() {
        let base = path.rsplit('/').next().unwrap_or(path);
        suffixes.entry(base.to_lowercase()).or_default().push(path);
    }
    let mut selected = BTreeMap::new();
    for doc in docs {
        check(cancel)?;
        if doc.path.is_empty() {
            continue;
        }
        let normalized = doc.path.replace('\\', "/").to_lowercase();
        let path = if let Some((key, _)) = files.get_key_value(&doc.path) {
            key.as_str()
        } else {
            let base = normalized.rsplit('/').next().ok_or(Error::Corrupt)?;
            let suffix = format!("/{normalized}");
            let mut hits = suffixes
                .get(base)
                .into_iter()
                .flatten()
                .copied()
                .filter(|p| {
                    let p = p.to_lowercase();
                    p == normalized || p.ends_with(&suffix)
                });
            let Some(hit) = hits.next() else { continue };
            if hits.next().is_some() {
                continue;
            }
            hit
        };
        selected.insert(doc.path.encode_utf16().collect::<Vec<_>>(), (path, doc));
    }
    let mut by_file = BTreeMap::new();
    let mut definitions = HashMap::new();
    for &(path, doc) in selected.values() {
        check(cancel)?;
        let nodes = files[path]["nodes"].as_array().ok_or(Error::Corrupt)?;
        if nodes.is_empty() {
            continue;
        }
        let sites = by_file.entry(path).or_insert_with(|| {
            nodes
                .iter()
                .filter_map(|n| Site::from(path, n))
                .collect::<Vec<_>>()
        });
        result.hashes.insert(path.to_owned(), doc.hash.clone());
        for occ in &doc.occurrences {
            if occ.roles & 1 == 0 {
                continue;
            }
            let Some(line) = occ.line else { continue };
            let line = line.checked_add(1).ok_or(Error::Corrupt)?;
            definitions.entry(occ.symbol.as_str()).or_insert_with(|| {
                let (name, _) = descriptor(&occ.symbol)?;
                sites
                    .iter()
                    .filter(|s| s.kind != "file" && s.name == name && s.start.abs_diff(line) <= 2)
                    .min_by_key(|s| s.start.abs_diff(line))
                    .map(|s| (path, s.id))
            });
        }
    }
    let sites: HashMap<_, _> = by_file
        .values()
        .flatten()
        .map(|s| ((s.path, s.id), s))
        .collect();
    let lookup = |symbol: &str| {
        definitions
            .get(symbol)
            .copied()
            .flatten()
            .and_then(|k| sites.get(&k).copied())
    };
    for symbol in definitions.keys() {
        if let Some(s) = lookup(symbol) {
            result.definitions.insert(
                (*symbol).to_owned(),
                Definition {
                    path: s.path.into(),
                    id: s.id.into(),
                    kind: s.kind.into(),
                },
            );
        }
    }
    let mut seen = HashSet::new();
    let mut emit = |source: &Site, symbol: &str, kind: &str, line: u32| {
        if let Some(target) = lookup(symbol) {
            if source.id != target.id
                && seen.insert((
                    source.id.to_owned(),
                    target.id.to_owned(),
                    kind.to_owned(),
                    line,
                ))
            {
                result.edges.push(Edge {
                    source: source.id.into(),
                    target: target.id.into(),
                    kind: kind.into(),
                    line: Some(line),
                    column: None,
                    metadata: Some(format!(
                        r#"{{"resolvedBy":"scip-overlay","refName":{},"confidence":1}}"#,
                        Value::from(target.name)
                    )),
                    provenance: Some("scip".into()),
                });
            }
        } else if !definitions.contains_key(symbol) {
            let ext = result
                .external
                .entry((source.path.into(), symbol.into(), kind.into()))
                .or_insert_with(|| External {
                    id: source.id.into(),
                    first_line: line,
                    count: 0,
                });
            ext.count += 1;
            ext.first_line = ext.first_line.min(line);
        }
    };
    for &(path, doc) in selected.values() {
        check(cancel)?;
        let Some(nodes) = by_file.get(path) else {
            continue;
        };
        let mut callers = HashMap::new();
        for occ in &doc.occurrences {
            if occ.roles & 1 != 0 {
                continue;
            }
            let Some(zero) = occ.line else { continue };
            let line = zero.checked_add(1).ok_or(Error::Corrupt)?;
            let Some((name, shape)) = descriptor(&occ.symbol) else {
                continue;
            };
            let Some(caller) = *callers.entry(line).or_insert_with(|| {
                nodes
                    .iter()
                    .filter(|s| s.contains(line))
                    .min_by_key(|s| s.end - s.start)
            }) else {
                continue;
            };
            if shape == Shape::Method && name == "<init>" {
                let owner = occ
                    .symbol
                    .rfind('#')
                    .filter(|i| *i > 0)
                    .map(|i| &occ.symbol[..=i])
                    .unwrap_or(&occ.symbol);
                emit(caller, owner, "instantiates", line);
            } else {
                let callable = lookup(&occ.symbol).map_or(shape == Shape::Method, |s| {
                    matches!(s.kind, "function" | "method")
                });
                emit(
                    caller,
                    &occ.symbol,
                    if callable { "calls" } else { "references" },
                    line,
                );
            }
        }
        for sym in &doc.symbols {
            let Some(source) = lookup(&sym.symbol) else {
                continue;
            };
            for rel in &sym.relationships {
                if !rel.implementation {
                    continue;
                }
                let method = |s: &str| matches!(descriptor(s), Some((_, Shape::Method)));
                let kind = if method(&sym.symbol) && method(&rel.symbol) {
                    "overrides"
                } else if lookup(&rel.symbol)
                    .is_some_and(|s| matches!(s.kind, "interface" | "trait" | "protocol"))
                {
                    "implements"
                } else {
                    "extends"
                };
                emit(source, &rel.symbol, kind, source.start);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn symbol_shapes() {
        assert_eq!(
            descriptor("scip-x npm t 1 a/`f name`(+1)."),
            Some(("f name", Shape::Method))
        );
        assert_eq!(descriptor("pkg/Thing#"), Some(("Thing", Shape::Type)));
        assert_eq!(descriptor("local x."), None);
        assert_eq!(descriptor("pkg/"), None);
    }

    #[test]
    fn binding_skips_self_and_unbound_internal_targets_and_merges_duplicates() {
        use wire::{Occurrence, Relationship, Symbol};
        let nodes = serde_json::json!({"nodes":[
            {"id":"a","kind":"class","name":"A","startLine":1,"endLine":8},
            {"id":"m","kind":"method","name":"run","startLine":2,"endLine":6},
            {"id":"i","kind":"interface","name":"I","startLine":9,"endLine":11}
        ]});
        let mut files = BTreeMap::from([("src/a.ts".into(), nodes.clone())]);
        let site = |symbol: &str, line, roles| Occurrence {
            symbol: symbol.into(),
            line: Some(line),
            roles,
        };
        let docs = [Document {
            path: "a.ts".into(),
            hash: "abc".into(),
            occurrences: vec![
                site("A#", 0, 1),
                site("A#run().", 1, 1),
                site("I#", 8, 1),
                site("I#", 2, 0),
                site("I#", 2, 0),
                site("A#run().", 2, 0),
                site("A#<init>().", 3, 0),
                site("I#missing().", 1, 1),
                site("I#missing().", 3, 0),
                site("other().", 4, 0),
                site("other().", 2, 0),
            ],
            symbols: vec![Symbol {
                symbol: "A#".into(),
                relationships: vec![Relationship {
                    symbol: "I#".into(),
                    implementation: true,
                }],
            }],
        }];
        let cancel = AtomicBool::new(false);
        let out = bind(&files, &docs, &cancel).unwrap();
        assert_eq!(out.definitions.len(), 3);
        assert_eq!(
            out.edges
                .iter()
                .map(|e| (e.source.as_str(), e.target.as_str(), e.kind.as_str()))
                .collect::<Vec<_>>(),
            [
                ("m", "i", "references"),
                ("m", "a", "instantiates"),
                ("a", "i", "implements")
            ]
        );
        assert_eq!(out.external.len(), 1);
        let ext = out.external.values().next().unwrap();
        assert_eq!((ext.first_line, ext.count), (3, 2));
        files.insert("other/a.ts".into(), nodes);
        assert!(bind(&files, &docs, &cancel).unwrap().hashes.is_empty());
        assert!(matches!(
            bind(&files, &docs, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        ));
    }
}
