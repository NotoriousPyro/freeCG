// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The nodes and uses of one file, for the languages of scripts and settings.

use crate::files::{FastMap, FastSet};
use crate::value::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const SIGNATURE_LIMIT: usize = 400;
const DOC_LIMIT: usize = 2000;

pub struct Sheet<'a> {
    pub path: &'a str,
    pub source: &'a str,
    language: &'static str,
    lines: Vec<usize>,
    now: u64,
    pub nodes: Vec<Value>,
    edges: Vec<Value>,
    ids: FastSet<String>,
    /// Uses, each with its places, and the node of the last place.
    uses: Vec<(Value, Vec<Value>, usize)>,
    known: FastMap<String, usize>,
    seen: FastSet<(usize, usize, usize)>,
}

fn cut(text: String, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text;
    }
    text.chars().take(limit - 1).chain(['…']).collect()
}

impl<'a> Sheet<'a> {
    pub fn new(path: &'a str, source: &'a str, language: &'static str) -> Result<Self, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis() as u64;
        let file = json!({
            "id": format!("file:{path}"), "kind": "file",
            "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
            "qualifiedName": path, "filePath": path, "language": language, "updatedAt": now,
            "startLine": 1, "endLine": source.split('\n').count(),
            "startColumn": 0, "endColumn": 0, "isExported": false,
        });
        let breaks = source.bytes().enumerate().filter(|(_, b)| *b == b'\n');
        Ok(Self {
            path,
            source,
            language,
            lines: [0]
                .into_iter()
                .chain(breaks.map(|(at, _)| at + 1))
                .collect(),
            now,
            nodes: vec![file],
            edges: Vec::new(),
            ids: FastSet::default(),
            uses: Vec::new(),
            known: FastMap::default(),
            seen: FastSet::default(),
        })
    }

    /// Line from 1 and column in UTF-16 code units.
    pub fn place(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|start| *start <= at);
        let from = self.lines[line - 1];
        let text = self.source.get(from..at).unwrap_or_default();
        (line, text.encode_utf16().count())
    }

    /// Add a node and return its position.
    pub fn declare(
        &mut self,
        parent: usize,
        kind: &str,
        name: &str,
        qualified: &str,
        range: std::ops::Range<usize>,
    ) -> usize {
        let (line, column) = self.place(range.start);
        let (last, width) = self.place(range.end);
        let mut text = format!("{}:{kind}:{qualified}:{line}", self.path);
        let id = loop {
            let digest = Sha256::digest(&text);
            let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
            let id = format!("{kind}:{hex}");
            if self.ids.insert(id.clone()) {
                break id;
            }
            text = format!("{hex}:{column}");
        };
        self.edges
            .push(json!({"source": self.nodes[parent]["id"], "target": id, "kind": "contains"}));
        self.nodes.push(json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": self.language, "updatedAt": self.now,
            "startLine": line, "endLine": last, "startColumn": column, "endColumn": width,
            "isExported": true,
        }));
        self.nodes.len() - 1
    }

    /// Take the nodes that the extractor of another language made for a part of this file.
    pub fn adopt<'e>(&mut self, nodes: Vec<Value>, edges: impl Iterator<Item = &'e Value>) {
        for mut node in nodes {
            node["language"] = self.language.into();
            self.nodes.push(node);
        }
        let known: FastSet<_> = self.nodes.iter().filter_map(|n| n["id"].as_str()).collect();
        let has = |id: &Value| id.as_str().is_some_and(|id| known.contains(id));
        let edges = edges.filter(|e| has(&e["source"]) && has(&e["target"]));
        self.edges.extend(edges.cloned());
    }

    /// Say where a node ends that was declared before its body was read.
    pub fn end(&mut self, node: usize, at: usize) {
        let (line, column) = self.place(at.min(self.source.len()));
        self.nodes[node]["endLine"] = line.into();
        self.nodes[node]["endColumn"] = column.into();
    }

    pub fn signature(&mut self, node: usize, text: &str) {
        let words: Vec<_> = text.split_whitespace().collect();
        self.nodes[node]["signature"] = cut(words.join(" "), SIGNATURE_LIMIT).into();
    }

    pub fn doc(&mut self, node: usize, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.nodes[node]["docstring"] = cut(text.to_owned(), DOC_LIMIT).into();
        }
    }

    /// A use at a byte of the source. `facts` is what the resolver needs besides the name.
    pub fn add_use(&mut self, owner: usize, kind: &str, name: &str, facts: Value, at: usize) {
        let key = format!("{kind} {name} {facts}");
        let next = self.uses.len();
        let found = *self.known.entry(key).or_insert(next);
        let (line, column) = self.place(at);
        let id = self.nodes[owner]["id"].clone();
        if found == next {
            let mut value = json!({
                "fromNodeId": id, "referenceName": name, "referenceKind": kind,
                "line": line, "column": column,
            });
            for (key, fact) in facts.as_object().into_iter().flatten() {
                value[key] = fact.clone();
            }
            self.uses.push((value, Vec::new(), usize::MAX));
        }
        if !self.seen.insert((found, owner, line)) {
            return;
        }
        let (_, places, latest) = &mut self.uses[found];
        if *latest != owner {
            places.push(id);
            *latest = owner;
        }
        places.extend([line.into(), column.into()]);
    }

    /// Give each place its own use if what a name means there depends on the line.
    pub fn split(&mut self, by_line: impl Fn(&str) -> bool) {
        for (value, places, latest) in std::mem::take(&mut self.uses) {
            if !value["referenceName"].as_str().is_some_and(&by_line) {
                self.uses.push((value, places, latest));
                continue;
            }
            let (mut id, mut line) = (Value::Null, None);
            for part in places {
                if part.is_string() {
                    id = part;
                } else if let Some(line) = line.take() {
                    let mut one = value.clone();
                    one["fromNodeId"] = id.clone();
                    one["line"] = Value::clone(&line);
                    one["column"] = part.clone();
                    self.uses.push((one, vec![id.clone(), line, part], latest));
                } else {
                    line = Some(part);
                }
            }
        }
        // The positions in `known` do not hold any more.
        self.known.clear();
    }

    /// The result of the extraction. With `hints` also what the resolver reads, `facts`
    /// under the name of the language.
    pub fn finish(self, hints: bool, facts: Map) -> Value {
        let mut result = json!({"unresolvedReferences": [], "errors": [], "durationMs": 0});
        if hints {
            if !self.uses.is_empty() {
                let uses = self.uses.into_iter().map(|(mut value, places, _)| {
                    value["at"] = places.into();
                    value
                });
                result["uses"] = uses.collect::<Vec<_>>().into();
            }
            result[self.language] = facts.into();
        }
        result["nodes"] = self.nodes.into();
        result["edges"] = self.edges.into();
        result
    }
}

/// Join a folder and a path. `None` if it leaves the project.
pub fn join(base: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(relative.split('/')) {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The folder of a path, empty for the root.
pub fn folder(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}
