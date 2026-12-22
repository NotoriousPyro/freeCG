// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Per-file half of server framework support: route and other synthetic nodes,
//! plus the handler sites that `resolve::server` links against the snapshot.
//!
//! The reference turns a framework on for a whole project from a manifest.
//! Extraction is cached by content, so a file has to show its own evidence
//! here: an import, an annotation or a conventional path.
mod csharp;
mod go;
mod java;
mod php;
mod play;
mod python;
mod ruby;
mod rust;
mod strip;
mod swift;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Compile once. JavaScript's `\w` and `\b` are ASCII only.
macro_rules! re {
    ($pattern:expr) => {{
        static CELL: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| $crate::server::js($pattern));
        &*CELL
    }};
}
pub(crate) use re;

pub(crate) fn js(pattern: &str) -> regex::Regex {
    let pattern = pattern
        .replace(r"\w", "[0-9A-Za-z_]")
        .replace(r"\b", r"(?-u:\b)");
    regex::Regex::new(&pattern).expect("framework pattern")
}

/// Columns and lengths count UTF-16 units, like every other native node.
fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

struct Source<'a> {
    path: &'a str,
    raw: &'a str,
    /// Comments are blank, offsets keep their line and column.
    text: String,
    lines: Vec<usize>,
    nodes: &'a [Value],
}

impl<'a> Source<'a> {
    fn new(path: &'a str, raw: &'a str, style: strip::Style, nodes: &'a [Value]) -> Self {
        let text = strip::comments(raw, style);
        let lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self {
            path,
            raw,
            text,
            lines,
            nodes,
        }
    }

    fn line(&self, at: usize) -> usize {
        self.lines.partition_point(|&start| start <= at)
    }

    /// The innermost node of these kinds that spans an offset.
    fn scope(&self, at: usize, kinds: &[&str]) -> Option<&'a Value> {
        let line = self.line(at);
        let place = (
            line as u64,
            units(&self.text[self.lines[line - 1]..at]) as u64,
        );
        let point = |n: &Value, line: &str, column: &str| {
            Some((n[line].as_u64()?, n[column].as_u64().unwrap_or(0)))
        };
        self.nodes
            .iter()
            .filter(|n| n["kind"].as_str().is_some_and(|k| kinds.contains(&k)))
            .filter(|n| {
                point(n, "startLine", "startColumn").is_some_and(|p| p <= place)
                    && point(n, "endLine", "endColumn").is_some_and(|p| p >= place)
            })
            .max_by_key(|n| point(n, "startLine", "startColumn"))
    }

    /// The declaration with this name on this line.
    fn declared(&self, name: &str, line: usize) -> Option<&'a Value> {
        self.nodes.iter().find(|n| {
            n["name"] == name
                && n["startLine"] == line
                && matches!(n["kind"].as_str(), Some("function" | "method"))
        })
    }
}

#[derive(Default)]
struct Found {
    nodes: Vec<Value>,
    seen: std::collections::BTreeSet<String>,
    sites: Vec<Value>,
    frameworks: std::collections::BTreeSet<&'static str>,
    hints: serde_json::Map<String, Value>,
}

/// The parts of a synthetic node that differ between frameworks.
struct Spec<'s> {
    prefix: &'s str,
    /// Joined with `:` and hashed, exactly like `boundedSyntheticId`.
    parts: &'s [&'s str],
    kind: &'s str,
    name: &'s str,
    qualified: &'s str,
    line: usize,
    end: usize,
    language: &'s str,
}

impl Found {
    fn node(&mut self, src: &Source<'_>, spec: Spec<'_>) -> String {
        let digest = Sha256::digest(spec.parts.join(":"));
        let hash: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{}:{hash}", spec.prefix);
        if self.seen.insert(id.clone()) {
            self.nodes.push(json!({
                "id": id, "kind": spec.kind, "name": spec.name,
                "qualifiedName": spec.qualified, "filePath": src.path,
                "language": spec.language, "startLine": spec.line, "endLine": spec.line,
                "startColumn": 0, "endColumn": spec.end,
            }));
        }
        id
    }

    fn sign(&mut self, id: &str, signature: String) {
        if let Some(node) = self.nodes.iter_mut().rfind(|n| n["id"] == *id) {
            node["signature"] = signature.into();
        }
    }

    /// `METHOD /path`, the shape most frameworks share.
    fn route(
        &mut self,
        src: &Source<'_>,
        language: &str,
        (method, path): (&str, &str),
        line: usize,
        end: usize,
    ) -> String {
        self.node(
            src,
            Spec {
                prefix: "route",
                parts: &[src.path, &line.to_string(), method, path],
                kind: "route",
                name: &format!("{method} {path}"),
                qualified: &format!("{}::route:{path}", src.path),
                line,
                end,
                language,
            },
        )
    }

    /// `hint` carries what only this file knows about the target.
    fn site(
        &mut self,
        framework: &'static str,
        from: &str,
        (kind, name): (&str, &str),
        line: usize,
        hint: Value,
    ) {
        self.frameworks.insert(framework);
        self.sites.push(json!({
            "fromNodeId": from, "referenceName": name, "referenceKind": kind,
            "line": line, "column": 0, "framework": framework, "hint": hint,
        }));
    }
}

/// Paths join as `/a/b`, whatever slashes either side has.
fn join(prefix: &str, sub: &str) -> String {
    let parts: Vec<_> = [prefix, sub]
        .iter()
        .map(|p| p.trim_matches('/'))
        .filter(|p| !p.is_empty())
        .collect();
    format!("/{}", parts.join("/"))
}

/// The class-level prefix that belongs to the type around `at`.
fn prefix<'p>(src: &Source<'_>, prefixes: &'p [(usize, String)], at: usize) -> &'p str {
    let owner = |at| src.scope(at, &["class", "interface", "struct"]);
    let outer = owner(at);
    prefixes
        .iter()
        .find(|(start, _)| {
            outer.is_none() || owner(*start).map(|n| &n["id"]) == outer.map(|n| &n["id"])
        })
        .map_or("", |(_, path)| path)
}

pub(crate) fn annotate(data: &mut Value, path: &str, language: &str, source: &str) {
    use strip::Style;
    let mut out = Found::default();
    {
        let empty = Vec::new();
        let nodes = data["nodes"].as_array().unwrap_or(&empty);
        let open = |style| Source::new(path, source, style, nodes);
        match language {
            "java" | "kotlin" if source.contains("org.springframework") => {
                java::extract(&open(Style::C), language, &mut out)
            }
            "yaml" | "properties" => {
                if path.ends_with(".routing.yml") {
                    php::routing(&open(Style::Plain), &mut out);
                } else if play::routes_file(path) {
                    play::extract(&open(Style::Plain), &mut out);
                } else {
                    java::config(&open(Style::Plain), &mut out);
                }
            }
            "scala" => play::package(source, &mut out),
            "python" if python::evidence(source) => python::extract(&open(Style::Python), &mut out),
            "ruby" if ruby::evidence(path, source) => ruby::extract(&open(Style::Ruby), &mut out),
            "php" => {
                if source.contains("Route::") && php::laravel(path, source) {
                    php::routes(&open(Style::Php), &mut out);
                }
                php::hooks(&open(Style::Plain), &mut out);
            }
            "csharp" if source.contains("[Http") || source.contains(".Map") => {
                csharp::extract(&open(Style::C), &mut out)
            }
            "go" => go::extract(&open(Style::Go), &mut out),
            "swift" => swift::extract(&open(Style::C), &mut out),
            "rust" if rust::evidence(source) => rust::extract(&open(Style::Rust), &mut out),
            _ => return,
        }
    }
    let Found {
        nodes,
        sites,
        frameworks,
        mut hints,
        ..
    } = out;
    if let Some(list) = data["nodes"].as_array_mut() {
        list.extend(nodes);
    }
    if !sites.is_empty() {
        hints.insert("sites".into(), sites.into());
    }
    if !frameworks.is_empty() {
        hints.insert("frameworks".into(), json!(frameworks));
    }
    if !hints.is_empty() {
        data["server"] = hints.into();
    }
}

#[cfg(test)]
mod tests;
