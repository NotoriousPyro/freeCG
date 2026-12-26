// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Resolve decoded references against one repository-relative, slash-separated snapshot.
//! Results are deltas: keep extraction edges separately. Sites retain decoder order
//! within each file, including repeated calls to the same target.

use crate::value::{json, Text, Value};
use freecg_contracts::phase;
use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    ops::{Deref, DerefMut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

use crate::files::FastMap;
pub use crate::files::Files;
use crate::{notebook, parallel};

#[derive(Debug, Default, PartialEq)]
pub struct Resolution {
    /// Decoder edge shape, with the reference resolver's metadata.
    pub edges: Vec<Link>,
    /// Original unresolvedReferences grouped by owning file (filePath is optional).
    pub unresolved: BTreeMap<String, Vec<Value>>,
    /// Names of routes that depend on other files, by node id.
    pub renames: BTreeMap<String, String>,
}

/// Links that a file can keep from one edit to the next, without a copy.
pub type Part = Arc<Vec<Link>>;

/// A resolution that borrows the sites of the snapshot.
#[derive(Default)]
pub struct Links<'a> {
    /// Edges in order, in parts that several threads can read.
    pub edges: Vec<Part>,
    pub unresolved: BTreeMap<&'a str, Vec<Cow<'a, Value>>>,
    pub renames: BTreeMap<String, String>,
}

fn nodes(file: &Value) -> impl Iterator<Item = &Value> {
    file["nodes"].as_array().into_iter().flatten()
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

/// File-path matching shared by Erlang includes and non-relative Solidity imports.
/// Exact path wins, then a same-directory suffix, then proximity. Preserve
/// extraction order on ties. A basename alone must be unique.
fn file_path_hit<'a>(names: &Names<'a>, path: &str, spec: &str) -> Option<Hit<'a>> {
    fn directory(path: &str) -> &str {
        path.rsplit_once('/').map_or("", |(dir, _)| dir)
    }
    let files = names
        .get(spec.rsplit('/').next()?)?
        .iter()
        .copied()
        .filter(|n| n["kind"] == "file");
    let hit = |node, confidence| Hit {
        node,
        strategy: "file-path",
        confidence,
    };
    if let Some(node) = files
        .clone()
        .find(|n| n["qualifiedName"] == spec || n["filePath"] == spec)
    {
        return Some(hit(node, 0.95));
    }
    let suffix = files.clone().filter(|n| {
        ["filePath", "qualifiedName"]
            .iter()
            .any(|key| n[*key].as_str().is_some_and(|s| s.ends_with(spec)))
    });
    if let Some(node) = suffix.min_by_key(|n| {
        let target = n["filePath"].as_str().unwrap_or_default();
        (
            directory(target) != directory(path),
            std::cmp::Reverse(ranking::proximity(path, target)),
        )
    }) {
        return Some(hit(node, 0.85));
    }
    unique(files).map(|node| hit(node, 0.7))
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.chars().enumerate().all(|(i, c)| {
            c == '_' || c == '$' || c.is_alphabetic() || (i != 0 && c.is_ascii_digit())
        })
}

/// Descriptions by name and kind of the reference, kind of the link, strategy and
/// confidence.
type Hows<'s> = FastMap<(&'s str, &'s str, &'s str, &'static str, u64), Arc<How>>;

#[derive(Clone, Copy)]
struct Hit<'a> {
    node: &'a Value,
    strategy: &'static str,
    confidence: f64,
}

impl<'a> Hit<'a> {
    fn same(&self, other: &Self) -> bool {
        std::ptr::eq(self.node, other.node)
            && (self.strategy, self.confidence) == (other.strategy, other.confidence)
    }

    fn imported(node: &'a Value) -> Self {
        Self {
            node,
            strategy: "import",
            confidence: 0.9,
        }
    }

    fn qualified(node: &'a Value) -> Self {
        Self {
            node,
            strategy: "qualified-name",
            confidence: 0.95,
        }
    }

    /// The compiler of the project named it.
    fn compiled(node: &'a Value) -> Self {
        Self {
            node,
            strategy: "compiler",
            confidence: 1.0,
        }
    }

    fn edge(self, file: &Value, site: &Value) -> Option<Link> {
        self.edge_among(file, site, &mut Hows::default())
    }

    /// As `edge`. Links with the same description share it.
    fn edge_among<'s>(self, file: &Value, site: &'s Value, hows: &mut Hows<'s>) -> Option<Link> {
        let source = site["fromNodeId"].as_str()?;
        let original = site["referenceKind"].as_str()?;
        let kind = match (original, self.node["kind"].as_str()?) {
            ("function_ref", _) => "references",
            ("calls", "class" | "struct") => "instantiates",
            ("extends", "interface" | "protocol")
                if nodes(file).any(|n| {
                    n["id"] == source
                        && !matches!(n["kind"].as_str(), Some("interface" | "protocol"))
                }) =>
            {
                "implements"
            }
            _ => original,
        };
        self.node["id"].as_str()?;
        let make = || {
            let mut metadata = json!({"confidence": self.confidence,"resolvedBy":self.strategy,"refName":site["referenceName"]});
            if kind != original {
                metadata["refKind"] = original.into();
            }
            if original == "function_ref" {
                metadata["fnRef"] = true.into();
            }
            Arc::new(How {
                kind: kind.into(),
                metadata: metadata.compact(),
                provenance: Value::Null,
            })
        };
        let how = match site["referenceName"].as_str() {
            Some(name) => {
                let key = (
                    name,
                    original,
                    kind,
                    self.strategy,
                    self.confidence.to_bits(),
                );
                hows.entry(key).or_insert_with(make).clone()
            }
            None => make(),
        };
        Some(Link {
            source: site["fromNodeId"].clone(),
            target: self.node["id"].clone(),
            line: site["line"].clone(),
            column: site["column"].clone(),
            how,
        })
    }
}

fn script_module<'a>(
    files: &'a Files,
    path: &str,
    spec: &str,
    language: &str,
) -> Option<&'a Value> {
    let spec = match spec {
        "." => "./",
        ".." => "../",
        _ => spec,
    };
    if !spec.starts_with("./") && !spec.starts_with("../") {
        return None;
    }
    let mut base = String::with_capacity(path.len() + spec.len() + 16);
    base.push_str(path.rsplit_once('/').map_or("", |(folder, _)| folder));
    // A trailing slash names a directory.
    let directory = spec.ends_with('/');
    for part in spec.trim_end_matches('/').split('/') {
        match part {
            "." => (),
            ".." => {
                if base.is_empty() {
                    return None;
                }
                base.truncate(base.rfind('/').unwrap_or(0));
            }
            "" => return None,
            _ => {
                if !base.is_empty() {
                    base.push('/');
                }
                base.push_str(part);
            }
        }
    }
    if directory && !base.is_empty() {
        base.push('/');
    }
    // Match EXTENSION_RESOLUTION in SpannerCG's src/resolution/import-resolver.ts.
    // Select the file before checking exports, even for an explicit extension.
    let suffixes: &[&str] = match language {
        "solidity" => &[],
        "javascript" => &[".js", ".jsx", ".mjs", ".cjs", "/index.js", "/index.jsx"],
        "jsx" => &[".jsx", ".js", "/index.jsx", "/index.js"],
        "typescript" => &[
            ".ts",
            ".tsx",
            ".d.ts",
            ".js",
            ".jsx",
            "/index.ts",
            "/index.tsx",
            "/index.js",
        ],
        "tsx" => &[
            ".tsx",
            ".ts",
            ".d.ts",
            ".js",
            ".jsx",
            "/index.tsx",
            "/index.ts",
            "/index.js",
        ],
        _ => return None,
    };
    let len = base.len();
    let found = suffixes
        .iter()
        .filter(|suffix| !directory || suffix.starts_with('/'))
        .find_map(|suffix| {
            let suffix = if directory { &suffix[1..] } else { suffix };
            base.truncate(len);
            base.push_str(suffix);
            files.get(&base)
        });
    base.truncate(len);
    found.or_else(|| files.get(&base)).or_else(|| {
        // TypeScript sources name the compiled file.
        let (stem, sources) = [
            (".js", &[".ts", ".tsx"][..]),
            (".jsx", &[".tsx"]),
            (".mjs", &[".mts"]),
            (".cjs", &[".cts"]),
        ]
        .iter()
        .find_map(|(ext, sources)| Some((base.strip_suffix(ext)?, *sources)))?;
        if !matches!(language, "typescript" | "tsx") {
            return None;
        }
        sources
            .iter()
            .find_map(|ext| files.get(&format!("{stem}{ext}")))
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Binding {
    Value,
    Type,
    InlineUnaliasedType,
    Default,
    DefaultType,
    Namespace,
}

impl Binding {
    fn type_only(&self) -> bool {
        matches!(
            self,
            Self::Type | Self::InlineUnaliasedType | Self::DefaultType
        )
    }
}

/// Words, quoted strings and punctuation of an import, without comments.
fn import_tokens(text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let end = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else if rest.starts_with("/*") {
            rest.find("*/").map_or(rest.len(), |i| i + 2)
        } else if matches!(first, '\'' | '"') {
            rest[1..].find(first).map_or(rest.len(), |i| i + 2)
        } else if first == '_' || first == '$' || first.is_alphanumeric() {
            rest.find(|c: char| c != '_' && c != '$' && !c.is_alphanumeric())
                .unwrap_or(rest.len())
        } else {
            first.len_utf8()
        };
        if !rest.starts_with("//") && !rest.starts_with("/*") {
            result.push(&rest[..end]);
        }
        rest = rest[end..].trim_start();
    }
    result
}

// Import refs use the local spelling. Only accept clauses whose signature
// proves the original name, including an optional alias. A default import
// comes first.
fn clauses(import: &Value) -> outline::Clauses {
    parse_clauses(import).unwrap_or_default().into()
}

fn parse_clauses(import: &Value) -> Option<Vec<(Text, Text, Binding)>> {
    let tokens = import_tokens(import["signature"].as_str()?);
    let mut tokens = tokens.strip_prefix(&["import"])?;
    if let [head @ .., ";"] = tokens {
        tokens = head;
    }
    let [clause @ .., "from", source] = tokens else {
        return None;
    };
    if quoted(source)? != import["name"].as_str()? {
        return None;
    }
    let (type_clause, mut clause) = match clause {
        ["type", rest @ ..] if !rest.is_empty() && rest[0] != "," => (true, rest),
        _ => (false, clause),
    };
    let mut found = Vec::new();
    if let Some(&name) = clause.first().filter(|name| identifier(name)) {
        let mode = if type_clause {
            Binding::DefaultType
        } else {
            Binding::Default
        };
        found.push((name.into(), name.into(), mode));
        let Some(rest) = clause[1..].strip_prefix(&[","]) else {
            return Some(found);
        };
        clause = rest;
    }
    if let ["*", "as", name] = clause {
        found.push(((*name).into(), (*name).into(), Binding::Namespace));
        return Some(found);
    }
    let ["{", names @ .., "}"] = clause else {
        return Some(found);
    };
    found.extend(names.split(|t| *t == ",").filter_map(|words| {
        // "type as T" aliases an ordinary export named type. A leading
        // type modifier in "type A as T" belongs only to that specifier.
        let default = if type_clause {
            Binding::Type
        } else {
            Binding::Value
        };
        let (original, binding, mode) = match words {
            [name] => (*name, *name, default),
            [name, "as", alias] => (*name, *alias, default),
            ["type", name] => (*name, *name, Binding::InlineUnaliasedType),
            ["type", name, "as", alias] => (*name, *alias, Binding::Type),
            _ => return None,
        };
        identifier(original).then(|| (binding.into(), original.into(), mode))
    }));
    Some(found)
}

/// The exported name behind a local name. Two clauses for it are ambiguous.
fn select<'c>(clauses: &'c [(Text, Text, Binding)], local: &str) -> Option<(&'c str, Binding)> {
    let mut found = clauses
        .iter()
        .filter(|(name, ..)| name.as_str() == local)
        .map(|(_, original, mode)| (original.as_str(), *mode));
    let first = found.next()?;
    let default = matches!(first.1, Binding::Default | Binding::DefaultType);
    (default || found.next().is_none()).then_some(first)
}

enum Imported<'a> {
    Named(&'a str),
    Default,
    Namespace,
}

impl<'a> Imported<'a> {
    fn new(original: &'a str, mode: Binding) -> Self {
        match mode {
            Binding::Default | Binding::DefaultType => Self::Default,
            Binding::Namespace => Self::Namespace,
            _ => Self::Named(original),
        }
    }
}

mod link;
mod loads;
pub use link::{How, Link};
mod outline;
pub mod table;
pub(crate) use outline::Outline;
use table::{Ids, Names, Test};
mod ccpp;
pub(crate) use ccpp::{
    annotate as annotate_ccpp, later_cpp, plain as plain_ccpp, prepare as prepare_ccpp,
};
mod csharp;
pub(crate) use csharp::{annotate as annotate_csharp, annotate_msbuild};
pub(crate) use dart::{annotate as annotate_dart, mend as mend_dart};
pub(crate) use swift::annotate as annotate_swift;
mod dynamic;
mod elisp;
mod elixir;
mod erlang;
mod erlang_behaviour;
mod haskell;
mod hcl;
pub(crate) use erlang_behaviour::annotate_erlang;
mod factories;
mod go;
mod java;
mod kotlin;
pub(crate) use kotlin::mend as mend_kotlin;
mod scala;
pub(crate) use builds::maven_libraries;
pub(crate) use java::annotate as annotate_jvm;
/// The form in which the readers of Java, Kotlin and Scala keep a file.
pub(crate) mod jvm {
    pub(crate) use super::java::facts::{Builder, Facts, Member, Op, Parameter, Type};
    #[cfg(test)]
    pub(crate) use super::java::tests::resolved_with;
}
pub mod lean;
pub(crate) use lua::annotate as annotate_lua;
pub(crate) use scala::mend as mend_scala;
pub mod kept;
mod lexical;
mod lua;
mod nix;
mod outside;
mod sql;
mod vbnet;
pub(crate) use vbnet::annotate as annotate_vbnet;
mod arkts;
mod bash;
mod cobol;
mod perl;
pub(crate) use arkts::annotate as annotate_arkts;
mod objc;
pub(crate) use objc::{annotate as annotate_objc, prepare as prepare_objc};
mod builds;
mod page;
mod pascal;
mod php;
mod powershell;
pub(crate) use php::annotate as annotate_php;
mod ruby;
pub(crate) use pascal::annotate as annotate_pascal;
pub(crate) use ruby::annotate as annotate_ruby;
mod nix_options;
mod python;
mod rustlang;
pub(crate) use rustlang::{annotate as annotate_rust, annotate_cargo};
mod dart;
mod modules;
mod runtime;
pub use runtime::NAME as RUN_TIME_NAME;
mod server;
mod solidity;
mod swift;
mod terraform;
mod uses;
pub(crate) use modules::annotate as annotate_manifest;
use modules::Modules;
pub(crate) use uses::Uses;
pub mod script;
pub use factories::annotate_factories;
pub(crate) use go::annotate as annotate_go;
pub(crate) use python::annotate as annotate_python;
pub(crate) use script::annotate as annotate_script;
pub use terraform::annotate_terraform;
mod forward;
mod methods;
pub use forward::annotate_exports;
use methods::Shapes;
mod ranking;
mod receiver;
mod synth;
mod web;
pub use receiver::annotate_receivers;
pub(crate) use synth::annotate as annotate_synth;
fn builtin(name: &str) -> bool {
    matches!(
        name,
        "console"
            | "window"
            | "document"
            | "global"
            | "process"
            | "Promise"
            | "Array"
            | "Object"
            | "String"
            | "Number"
            | "Boolean"
            | "Date"
            | "Math"
            | "JSON"
            | "RegExp"
            | "Error"
            | "Map"
            | "Set"
            | "setTimeout"
            | "setInterval"
            | "clearTimeout"
            | "clearInterval"
            | "fetch"
            | "require"
            | "module"
            | "exports"
            | "__dirname"
            | "__filename"
            | "useState"
            | "useEffect"
            | "useContext"
            | "useReducer"
            | "useCallback"
            | "useMemo"
            | "useRef"
            | "useLayoutEffect"
            | "useImperativeHandle"
            | "useDebugValue"
    )
}

/// Whether script names can mean a node.
fn indexed(node: &Value) -> bool {
    node["kind"] != "import"
        && matches!(
            node["language"].as_str(),
            None | Some("typescript" | "tsx" | "javascript" | "jsx")
        )
        && !web::synthetic(node)
}

fn reachable(files: &Files, path: &str, site: &Value, node: &Value) -> bool {
    if node["kind"] != "function" {
        return true;
    }
    if !node["qualifiedName"]
        .as_str()
        .is_some_and(|q| q.contains("::"))
    {
        return true;
    }
    let Some(owner) = node["filePath"].as_str() else {
        return false;
    };
    let Some(file) = files.get(owner) else {
        return false;
    };
    let line = site["line"].as_u64().filter(|_| path == owner);
    files.outline(file).reachable(file, node, line)
}

/// Ranking of the declarations of a name that a site can reach.
fn ranked<'a>(
    names: &Names<'a>,
    files: &Files,
    path: &str,
    language: &str,
    site: &Value,
    name: &str,
) -> Option<(&'a Value, f64)> {
    let test = |path: &str, n: &Value| reachable(files, path, site, n);
    let candidates = names.passing(name, path, Test::Reachable, test)?;
    ranking::choose(path, language, site, &candidates)
}

fn exact<'a>(
    names: &Names<'a>,
    files: &Files,
    path: &str,
    language: &str,
    site: &Value,
) -> Option<Hit<'a>> {
    exact_of(names, files, path, language, site, false)
}

/// Whether a bare name can mean a declaration without an import.
fn visible(files: &Files, path: &str, node: &Value) -> bool {
    !matches!(node["kind"].as_str(), Some("method" | "property"))
        && (node["filePath"] == path
            || !node["filePath"]
                .as_str()
                .and_then(|p| files.get(p))
                .is_some_and(|file| files.outline(file).module))
}

/// As `exact`, of all declarations or of those that need no import.
fn exact_of<'a>(
    names: &Names<'a>,
    files: &Files,
    path: &str,
    language: &str,
    site: &Value,
    bare: bool,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let pool = names.get(name)?;
    let seen = |path: &str, n: &Value| !bare || visible(files, path, n);
    if site["referenceKind"] == "function_ref" {
        let function = |path: &str, n: &Value| n["kind"] == "function" && seen(path, n);
        let other = |n: &&Value| n["id"] != site["fromNodeId"];
        let own = names.within(name, path).iter().copied();
        let local: Vec<_> = own
            .filter(|n| n["filePath"] == path && function(path, n))
            .filter(other)
            .collect();
        let (node, confidence) = if local.is_empty() {
            let kind = match bare {
                true => Test::VisibleFunction,
                false => Test::Function,
            };
            let node = match names.passing(name, path, kind, function) {
                Some(found) => unique(found.into_iter().filter(other)),
                // Among so many the second one is near.
                None => unique(
                    pool.iter()
                        .copied()
                        .filter(|n| function(path, n) && other(n)),
                ),
            };
            (node?, 0.8)
        } else {
            (
                *local.iter().min_by_key(|n| n["startLine"].as_u64())?,
                if local.len() == 1 { 0.95 } else { 0.9 },
            )
        };
        return Some(Hit {
            node,
            confidence,
            strategy: "function-ref",
        });
    }
    let kind = match bare {
        true => Test::Visible,
        false => Test::Script,
    };
    let candidates = names.passing(name, path, kind, |path, n| {
        seen(path, n)
            && reachable(files, path, site, n)
            // A bare name never means a member of an interface or of an ambient class.
            && (n["kind"] != "method" || !receiver::declared(names, n))
    })?;
    let (node, confidence) = ranking::choose(path, language, site, &candidates)?;
    Some(Hit {
        node,
        strategy: "exact-match",
        confidence,
    })
}

/// A name without an import can only mean this file or a global script.
/// Members need a receiver.
fn unbound<'a>(
    names: &Names<'a>,
    files: &Files,
    path: &str,
    language: &str,
    site: &Value,
) -> Option<Hit<'a>> {
    // Both ways need one that is visible. Most names have none.
    let pool = names.get(site["referenceName"].as_str()?)?;
    if pool.len() <= ranking::AMBIGUOUS_LIMIT && !pool.iter().any(|n| visible(files, path, n)) {
        return None;
    }
    exact(names, files, path, language, site)
        .filter(|hit| visible(files, path, hit.node))
        .or_else(|| exact_of(names, files, path, language, site, true))
}

// Build once per file. A None entry is ambiguous or unsupported and
// must not accidentally fall through to bare name resolution.
type Bindings<'a> = BTreeMap<&'a str, Option<(&'a Value, &'a str, Binding)>>;
fn bindings<'a>(files: &'a Files, file: &'a Value) -> Bindings<'a> {
    let mut result = Bindings::new();
    let outline = files.outline(file);
    for binding in file["unresolvedReferences"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["referenceKind"] == "imports")
    {
        let Some(name) = binding["referenceName"].as_str().filter(|s| identifier(s)) else {
            continue;
        };
        let Some(line) = binding["line"].as_u64() else {
            continue;
        };
        let mut covering = outline
            .imports(file)
            .filter(|(n, _)| {
                n["startLine"].as_u64().is_some_and(|l| l <= line)
                    && n["endLine"].as_u64().is_some_and(|l| l >= line)
            })
            .peekable();
        if covering.peek().is_none() {
            continue;
        }
        let entry = unique(covering.filter_map(|(n, clauses)| {
            select(clauses, name).map(|(original, mode)| (n, original, mode))
        }));
        result
            .entry(name)
            .and_modify(|v| *v = None)
            .or_insert(entry);
    }
    for node in nodes(file).filter(|n| n["kind"] != "import" && n["kind"] != "method") {
        if let Some(slot) = node["name"].as_str().and_then(|name| result.get_mut(name)) {
            *slot = None;
        }
    }
    result
}

/// What the references of one script mean.
struct Known<'a> {
    bindings: Bindings<'a>,
    /// By what two sites have in common, unless a result depends on the place.
    hits: FastMap<Box<str>, Option<Option<Hit<'a>>>>,
    key: String,
}

impl<'a> Known<'a> {
    fn new(files: &'a Files, file: &'a Value) -> Self {
        Self {
            bindings: bindings(files, file),
            hits: FastMap::default(),
            key: String::new(),
        }
    }

    /// Write what decides the meaning of a site apart from its place. `None` if the
    /// place or facts that few sites have can matter.
    fn describe(&mut self, site: &Value) -> Option<()> {
        self.key.clear();
        for (fact, value) in site.as_object()?.iter() {
            match fact {
                "line" | "column" | "fromNodeId" => continue,
                "referenceKind" => match value.as_str()? {
                    "calls" | "references" | "instantiates" | "extends" | "implements" => (),
                    _ => return None,
                },
                "referenceName" | "shape" => (),
                _ => return None,
            }
            self.key.push_str(value.as_str()?);
            self.key.push('\n');
        }
        Some(())
    }

    fn find(
        &mut self,
        shapes: &mut Shapes<'_, 'a>,
        files: &Modules<'a>,
        path: &str,
        language: &'a str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let names = shapes.names;
        let shared = self.describe(site).is_some();
        if let Some(Some(hit)) = self.hits.get(self.key.as_str()).filter(|_| shared) {
            return *hit;
        }
        let hit = script_reference(shapes, &self.bindings, names, files, path, language, site);
        if shared && !self.hits.contains_key(self.key.as_str()) {
            // Ranking compares the lines of declarations in the same file.
            let own = names.within(site["referenceName"].as_str()?, path);
            let near = own.iter().any(|n| n["filePath"] == path);
            self.hits
                .insert(self.key.as_str().into(), (!near).then_some(hit));
        }
        hit
    }
}

fn script_reference<'a>(
    shapes: &mut Shapes<'_, 'a>,
    bindings: &Bindings<'a>,
    names: &Names<'a>,
    files: &Modules<'a>,
    path: &str,
    language: &'a str,
    site: &Value,
) -> Option<Hit<'a>> {
    let file = files.get(path)?;
    let name = site["referenceName"].as_str()?;
    let kind = site["referenceKind"].as_str()?;
    if kind == "calls" && (site["parameterCall"] == true || site["collectionCall"] == true) {
        return None;
    }
    if kind == "imports" && (name.starts_with("./") || name.starts_with("../")) {
        // The qualified-name lookup takes the first local declaration,
        // even for subsequent imports of the same module.
        let mut imports = files.outline(file).imports(file).map(|(n, _)| n);
        return Some(Hit::qualified(imports.find(|n| n["name"] == name)?));
    }
    if kind == "imports" && !identifier(name) {
        // A package of this repository, or an alias of a path.
        let module = files.find(path, name, language)?;
        return nodes(module)
            .find(|n| n["kind"] == "file")
            .map(Hit::imported);
    }
    let shape = site["shape"].as_str();
    if let Some(shape) = shape {
        // The callee is a member, or a name bound in this file, so an equal
        // name elsewhere is no evidence.
        let found = shapes.target(file, shape).filter(|target| {
            !target.narrowable
                || !shapes
                    .overrides
                    .overridden(names, files, language, target.node)
        });
        if let Some(target) = found {
            if kind == "function_ref"
                && !matches!(target.node["kind"].as_str(), Some("function" | "method"))
            {
                return None;
            }
            // A static member of an imported class is an import, as below.
            let owner = name.split_once('.').and_then(|(o, _)| bindings.get(o));
            if target.node["isStatic"] == true && owner.is_some_and(Option::is_some) {
                return Some(Hit::imported(target.node));
            }
            return Some(verified(
                &mut shapes.words,
                names,
                files,
                path,
                language,
                site,
                target.node,
            ));
        }
        if !name.contains('.') {
            return None;
        }
    }
    if kind == "calls" && name.contains('.') {
        let (owner, member) = name.split_once('.')?;
        if site.get("factory").is_some() {
            return factories::resolve(&mut shapes.words, names, files, file, path, language, site)
                .filter(|hit| {
                    hit.node["isStatic"] == true
                        || !shapes
                            .overrides
                            .overridden(names, files, language, hit.node)
                });
        }
        if let Some(binding) = bindings.get(owner) {
            let (import, original, mode) = binding.as_ref()?;
            if mode.type_only() {
                return None;
            }
            let module = files.find(path, import["name"].as_str()?, language)?;
            let original = match mode {
                Binding::Default => "default",
                Binding::Namespace => member,
                _ => original,
            };
            let (target, symbol) = forward::lookup(files, module, original, language)?;
            if *mode == Binding::Namespace {
                return Some(Hit::imported(symbol));
            }
            if symbol["kind"] == "class" {
                let qualified = format!("{}::{member}", symbol["qualifiedName"].as_str()?);
                return unique(
                    files
                        .outline(target)
                        .named(target, &qualified)
                        .filter(|n| n["kind"] == "method"),
                )
                .map(Hit::imported);
            }
        }
        // A receiver bound to an unknown value needs a written type.
        if shape.is_some() && site["receiverType"].is_null() {
            return None;
        }
        return receiver::resolve(names, path, language, site);
    }
    if builtin(name) && !bindings.contains_key(name)
        || !identifier(name)
        || !matches!(
            kind,
            "calls"
                | "imports"
                | "references"
                | "instantiates"
                | "extends"
                | "implements"
                | "function_ref"
        )
    {
        return None;
    }
    let Some(binding) = bindings.get(name) else {
        if kind == "imports" {
            // A re-export without a local binding is still an import site.
            // Require both the declared module path and the reference's
            // exact-name ranking to identify the same declaration.
            let line = site["line"].as_u64()?;
            let export = unique(file["forwarded"].as_array()?.iter().filter(|e| {
                e["name"] == name
                    && e["line"].as_u64().is_some_and(|l| l <= line)
                    && e["end"].as_u64().is_some_and(|l| l >= line)
            }))?;
            let module = files.find(path, export["module"].as_str()?, language)?;
            let (_, symbol) = forward::lookup(files, module, name, language)?;
            let hit = exact(names, files, path, language, site)?;
            return (hit.node["id"] == symbol["id"]).then_some(hit);
        }
        return unbound(names, files, path, language, site);
    };
    let (import, original, mode) = binding.as_ref()?;
    if mode.type_only() && matches!(kind, "calls" | "instantiates" | "function_ref") {
        return None;
    }
    if kind == "imports"
        && file["forwarded"].as_array().into_iter().flatten().any(|e| {
            e["name"] == name
                && e["module"] != import["name"]
                && site["line"].as_u64().is_some_and(|l| {
                    e["line"].as_u64().unwrap_or_default() <= l
                        && l <= e["end"].as_u64().unwrap_or_default()
                })
        })
    {
        return None;
    }
    let spec = import["name"].as_str()?;
    let target = files.find(path, spec, language);
    let Some(target) = target.filter(|_| !shapes.declares_module(spec)) else {
        // Bare module names must have a matching ambient declaration.
        // Never use an arbitrary same-named project symbol for a package.
        if original != &name && matches!(mode, Binding::Value | Binding::Type) {
            return shapes.ambient(spec, original).map(Hit::imported);
        }
        if original != &name
            || spec.starts_with('.')
            || matches!(
                mode,
                Binding::Default | Binding::DefaultType | Binding::Namespace
            )
        {
            return None;
        }
        let declared = |hit: &Hit<'a>| {
            let owner = files.get(hit.node["filePath"].as_str()?)?;
            let line = hit.node["startLine"].as_u64()?;
            let container = unique(owner["ambient"].as_array()?.iter().filter(|a| {
                a[1].as_u64().is_some_and(|start| start <= line)
                    && a[2].as_u64().is_some_and(|end| end >= line)
            }))?;
            (container[0] == spec && hit.node["isExported"] == true).then_some(())
        };
        let hit = exact(names, files, path, language, site);
        return hit
            .filter(|hit| declared(hit).is_some())
            .or_else(|| shapes.ambient(spec, original).map(Hit::imported));
    };
    if original == &name
        && matches!(
            mode,
            Binding::Value | Binding::Type | Binding::InlineUnaliasedType
        )
        && target["localExports"]
            .as_array()
            .is_some_and(|list| list.iter().any(|n| n == name))
    {
        let hit = exact(names, files, path, language, site)?;
        if hit.node["qualifiedName"] == name
            && hit.node["isExported"] != true
            && nodes(target).any(|n| std::ptr::eq(n, hit.node))
        {
            return Some(hit);
        }
    }
    if *mode == Binding::Namespace {
        return None;
    }
    if matches!(mode, Binding::Default | Binding::DefaultType) {
        let (_, symbol) = forward::lookup(files, target, "default", language)?;
        if kind == "function_ref" && symbol["kind"] != "function" {
            return None;
        }
        // Name ranking supplies reference metadata. The explicit module
        // and its default declaration determine the actual destination.
        let by_name = exact(names, files, path, language, site).filter(|hit| {
            std::ptr::eq(hit.node, symbol)
                || (*mode == Binding::DefaultType && symbol["name"] == name)
        });
        return Some(by_name.map_or_else(
            || Hit::imported(symbol),
            |hit| Hit {
                node: symbol,
                ..hit
            },
        ));
    }
    let (_, symbol) = forward::lookup(files, target, original, language)?;
    // extractJSImports keeps the literal "type A" when there is no
    // alias. The oracle therefore falls through to name matching for A.
    if *mode == Binding::InlineUnaliasedType {
        if unique(names.get(name)?.iter().copied()).is_none() {
            return Some(Hit::imported(symbol));
        }
        return Some(Hit {
            node: symbol,
            strategy: "exact-match",
            confidence: if symbol["language"].as_str().unwrap_or(language) == language {
                0.9
            } else {
                0.5
            },
        });
    }
    (symbol["kind"] != "import"
        && (kind != "function_ref"
            || matches!(symbol["kind"].as_str(), Some("function" | "method"))))
    .then_some(Hit::imported(symbol))
}

/// A verified call target. Keep the metadata of the name heuristics when they
/// select the same declaration.
fn verified<'a>(
    words: &mut methods::Words<'a>,
    names: &Names<'a>,
    files: &Files,
    path: &str,
    language: &'a str,
    site: &Value,
    node: &'a Value,
) -> Hit<'a> {
    let name = site["referenceName"].as_str().unwrap_or_default();
    let by_name = match name.rsplit_once('.') {
        None => exact(names, files, path, language, site),
        Some((receiver, method)) => receiver::resolve(names, path, language, site).or_else(|| {
            Some(Hit {
                node,
                strategy: "instance-method",
                confidence: words.corroborated(names, path, language, receiver, method, node)?,
            })
        }),
    };
    by_name
        .filter(|hit| std::ptr::eq(hit.node, node))
        .unwrap_or(Hit {
            node,
            strategy: if site["referenceKind"] == "function_ref" {
                "function-ref"
            } else if node["kind"] == "method" {
                "instance-method"
            } else {
                "exact-match"
            },
            confidence: 0.9,
        })
}

fn quoted(text: &str) -> Option<&str> {
    let quote = text.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let inner = text.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.contains(quote) && !inner.contains('\\')).then_some(inner)
}

/// Languages with an index of their own. No name of another language can mean one of theirs.
const APART: [&str; 10] = [
    "lean",
    "elixir",
    "haskell",
    "hcl",
    "powershell",
    "bash",
    "elisp",
    "perl",
    "html",
    "css",
];

fn apart(node: &Value) -> bool {
    node["language"]
        .as_str()
        .is_some_and(|l| APART.contains(&l) || BUILD.contains(&l))
}

/// Languages of the nodes of a build. They can be in a file of Kotlin or XML.
const BUILD: [&str; 2] = ["gradle", "maven"];

/// Whether a file is in one of those languages.
fn apart_file(file: &Value) -> bool {
    APART.iter().any(|language| file[*language].is_object())
}

// Keep the script family and Go package index separate. Lean, SQL, Elixir, Haskell, HCL,
// PowerShell, Bash, Emacs Lisp and Lua have indexes of their own, and no other language can mean one of
// their names. All other language slices share the same per-language declaration lookup.
fn language_indexes(files: &Files) -> BTreeMap<&str, Names<'_>> {
    let named = |n: &Value| n["kind"] != "import" && !web::synthetic(n) && !server::twin(n);
    let batches = parallel::ranges(files.len(), 128);
    let found = parallel::map(&batches, |batch| {
        let mut languages = BTreeSet::new();
        // Nothing outside a notebook can mean a name of it, so it is no rival for one.
        let shared = batch.clone().filter(|i| !notebook::is(files.at(*i).0));
        let nodes = shared.flat_map(|i| {
            let nodes = nodes(files.at(i).1);
            nodes.map(move |node| (i, node))
        });
        for (i, node) in nodes {
            let (Some(lang), Some(_)) = (node["language"].as_str(), node["name"].as_str()) else {
                continue;
            };
            if !matches!(
                lang,
                "javascript"
                    | "typescript"
                    | "tsx"
                    | "jsx"
                    | "go"
                    | "lua"
                    | "luau"
                    | "terraform"
                    | "sql"
                    | "lean"
                    | "elixir"
                    | "haskell"
                    | "hcl"
                    | "powershell"
                    | "bash"
                    | "elisp"
                    | "perl"
                    | "html"
                    | "css"
                    | "gradle"
                    | "maven"
            ) && !languages.contains(&(lang, i))
                && named(node)
            {
                languages.insert((lang, i));
            }
        }
        languages
    });
    let mut languages: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (lang, i) in found.into_iter().flatten() {
        languages.entry(lang).or_default().push(i);
    }
    let index = |lang, at: &[usize]| Names::at(files, at, |n| n["language"] == lang && named(n));
    let indexes = languages.into_iter().map(|(l, at)| (l, index(l, &at)));
    indexes.collect()
}

/// A Delphi unit owns a form with the same stem in the same directory.
/// Use the snapshot paths directly so a deleted form cannot survive a replay.
fn pascal_form(files: &Files, path: &str, form: &Value) -> Option<Value> {
    let (stem, ext) = path.rsplit_once('.')?;
    if !ext.eq_ignore_ascii_case("dfm") && !ext.eq_ignore_ascii_case("fmx") {
        return None;
    }
    let unit_path = format!("{stem}.pas");
    let unit =
        nodes(files.get(&unit_path)?).find(|n| n["kind"] == "file" && n["language"] == "pascal")?;
    Some(json!({
        "source":unit["id"],"target":form["id"],"kind":"references",
        "line":unit["startLine"],"provenance":"heuristic",
        "metadata":{"synthesizedBy":"pascal-form","registeredAt":unit_path}
    }))
}

/// Languages whose resolver keeps results from one site to the next.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Engine {
    ObjC,
    CSharp,
    Cc,
    Jvm,
    Rust,
    Python,
    Go,
    Dart,
    Swift,
    Php,
    Ruby,
    Basic,
    Lua,
}

impl Engine {
    fn of(language: Option<&str>) -> Option<Self> {
        Some(match language? {
            "objc" => Self::ObjC,
            "csharp" => Self::CSharp,
            "c" | "cpp" => Self::Cc,
            "java" | "kotlin" | "scala" => Self::Jvm,
            "rust" => Self::Rust,
            "python" => Self::Python,
            "go" => Self::Go,
            "dart" => Self::Dart,
            "swift" => Self::Swift,
            "php" => Self::Php,
            "ruby" => Self::Ruby,
            "vbnet" => Self::Basic,
            "lua" | "luau" => Self::Lua,
            _ => return None,
        })
    }
}

/// Edges and open sites of one file.
type Resolved<'a> = (Vec<Link>, Vec<Cow<'a, Value>>);

/// The same with what each site gave, if one met a cycle, and the language.
type FirstTry<'a> = (Resolved<'a>, Vec<(Option<Hit<'a>>, bool)>, Option<&'a str>);

/// The file of a site. A site from `Files::uses` can live shorter than the snapshot.
#[derive(Clone, Copy)]
struct Within<'s, 'a> {
    path: &'a str,
    file: &'a Value,
    language: Option<&'a str>,
    lives: PhantomData<&'s &'a ()>,
}

/// Files that share what a resolver found out. See `Snapshot::jvm`.
const GROUP: usize = 32;

/// Tables that threads share, and what one thread found out from them. A result does
/// not depend on what was known before it, with two exceptions. If its evaluation
/// meets itself, it depends on where the cycle was entered: `cyclic`. If a limit cut
/// it short, it depends on all that was known: `ordered`. A thread that takes its
/// files in order never knows more at a site than one thread for all files, so it
/// meets every limit that this one does.
struct Resolver<T, S> {
    tables: Arc<T>,
    state: S,
    cyclic: Cell<bool>,
    ordered: Cell<bool>,
}

impl<T, S: Default> Resolver<T, S> {
    fn over(tables: Arc<T>) -> Self {
        Self {
            tables,
            state: S::default(),
            cyclic: Cell::default(),
            ordered: Cell::default(),
        }
    }

    fn meets(&self, cyclic: bool) {
        self.cyclic.set(self.cyclic.get() || cyclic);
    }

    /// The result, and whether it met a cycle.
    fn watched<R>(&self, run: impl FnOnce() -> R) -> (R, bool) {
        let before = self.cyclic.replace(false);
        let result = run();
        (result, self.cyclic.replace(before || self.cyclic.get()))
    }
}

impl<T, S> Deref for Resolver<T, S> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.tables
    }
}

/// Only while `new` builds the tables.
impl<T, S> DerefMut for Resolver<T, S> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::get_mut(&mut self.tables).expect("threads do not share the tables yet")
    }
}

/// What the resolvers of all languages share.
struct Snapshot<'a> {
    files: &'a Files,
    /// Declarations of scripts.
    names: Names<'a>,
    go: Names<'a>,
    /// Declarations of other languages.
    indexes: BTreeMap<&'a str, Names<'a>>,
    empty: Names<'a>,
    /// Use one thread for each engine, to compare in tests.
    alone: bool,
    /// Set if a limit cut short what the links of a Python file are. Then they depend on
    /// all files.
    limited: AtomicBool,
    /// What is known of Java, Kotlin and Scala files, and what was linked.
    jvm: outside::Run,
    /// The same for Go files.
    go_files: outside::Run,
    /// The same for Rust files.
    rust_files: outside::Run,
    /// The same for C and C++ files.
    cc_files: outside::Run,
}

impl<'a> Snapshot<'a> {
    fn of(&self, language: &str) -> &Names<'a> {
        self.indexes.get(language).unwrap_or(&self.empty)
    }

    /// Whether declarations of several languages have a name.
    fn shared(&self, name: &str) -> bool {
        self.indexes
            .values()
            .chain([&self.go, &self.names])
            .filter(|index| index.contains_key(name))
            .nth(1)
            .is_some()
    }

    /// Resolve the sites of a file in order.
    fn file(
        &self,
        web: &web::Index<'_, 'a>,
        position: usize,
        mut find: impl for<'s> FnMut(Within<'s, 'a>, &'s Value) -> Option<Hit<'s>>,
    ) -> Resolved<'a> {
        let (path, file) = self.files.at(position);
        let mut edges = Vec::new();
        let mut open = Vec::new();
        let file_node = unique(nodes(file).filter(|n| n["kind"] == "file"));
        let language = file_node.and_then(|n| n["language"].as_str());
        if language == Some("arkts") {
            let states = file["arkStateEdges"].as_array().into_iter().flatten();
            edges.extend(states.cloned().map(Link::from));
        }
        if language == Some("pascal") {
            let form = file_node.and_then(|node| pascal_form(self.files, path, node));
            edges.extend(form.map(Link::from));
        }
        let start = edges.len();
        let mut hows = Hows::default();
        let within = Within {
            path,
            file,
            language,
            lives: PhantomData,
        };
        for site in list(&file["unresolvedReferences"]) {
            let mut hit = find(within, site);
            // The reference counts candidates before filtering by language.
            // Keep foreign names out of target selection but account for ties.
            if let Some(h) = hit
                .as_mut()
                .filter(|h| h.strategy == "exact-match" && h.confidence == 0.9)
            {
                if let Some(name) = site["referenceName"].as_str() {
                    let module_only = language == Some("erlang")
                        && h.node["kind"] == "namespace"
                        && (site["referenceKind"] == "implements" || erlang::app_resource(path));
                    if !module_only && self.shared(name) {
                        let target = h.node["filePath"].as_str().unwrap_or_default();
                        h.confidence = if ranking::proximity(path, target) >= 30 {
                            0.7
                        } else {
                            0.4
                        };
                    }
                }
            }
            let hit = web.resolve(&edges, path, language, file, site, hit);
            match hit.and_then(|h| h.edge_among(file, site, &mut hows)) {
                Some(edge) => edges.push(edge),
                None => open.push(Cow::Borrowed(site)),
            }
        }
        open.extend(list(&file["runtime"]).map(Cow::Borrowed));
        let mut seen = uses::Seen::default();
        // Read for this file alone, since they take much of its memory.
        for (at, site) in list(&self.files.uses(position)).enumerate() {
            if at == 0 {
                seen.ids = (nodes(file).map(|n| &n["id"]))
                    .filter_map(|id| Some((id.as_str()?, id)))
                    .collect();
                seen.places
                    .extend(edges[start..].iter().filter_map(uses::place));
            }
            if let Some(hit) = find(within, site) {
                uses::edges(site, hit, &mut seen, &mut edges);
            }
        }
        edges.shrink_to_fit();
        (edges, open)
    }

    /// Resolve all files of one engine. The result is that of one thread that takes
    /// them in order.
    fn engine(
        &self,
        web: &web::Index<'_, 'a>,
        engine: Engine,
        list: &[usize],
    ) -> Vec<Resolved<'a>> {
        let files = self.files;
        match engine {
            Engine::ObjC => {
                let index = objc::Index::new(files);
                self.threads(web, list, index, |own, local, path, site| {
                    own.resolve(files, local, path, site)
                })
            }
            Engine::CSharp | Engine::Swift => {
                let index = match engine {
                    Engine::Swift => swift::index(files),
                    _ => csharp::index(files),
                };
                self.nominal(web, list, index, |own, local, path, site| {
                    own.resolve(files, local, path, site)
                })
            }
            Engine::Cc => {
                let first = ccpp::Index::new(files);
                let new = || Resolver::over(first.tables.clone());
                // Declarations tell all that they need of other files.
                let known = self.cc_files.known(0);
                let todo = list.iter().filter(|position| !known.contains(position));
                self.cc_files.linked(0, todo.copied().collect());
                parallel::map_with(list, new, |index: &mut ccpp::Index<'a>, position| {
                    if known.contains(position) {
                        return Resolved::default();
                    }
                    self.file(web, *position, |within, site| {
                        let local = self.of(within.language.unwrap_or_default());
                        index.resolve(files, local, within.path, site)
                    })
                })
            }
            Engine::Jvm => self.jvm(web, list),
            Engine::Rust => self.rust(web, list),
            Engine::Python => {
                let index = python::Index::new(files);
                let (found, limited) =
                    self.try_threads(web, list, index, |own, local, path, site| {
                        own.resolve(files, local, path, site)
                    });
                self.limited.fetch_or(limited, Ordering::Relaxed);
                found
            }
            Engine::Go => {
                let index = go::Index::new(files, &self.go);
                let _ = self.go_files.names.set(index.imported.clone());
                let modules = index.modules;
                let known = self.go_files.known(modules);
                let new = |position: &&usize| !known.contains(position);
                let mut todo: Vec<usize> = list.iter().filter(new).copied().collect();
                let find = |own: &go::Index<'_, 'a>, _: &Names<'a>, path: &str, site: &Value| {
                    own.resolve(path, site)
                };
                let (mut found, limited) = self.try_threads(web, &todo, index, find);
                if limited {
                    self.go_files.limit();
                    if todo.len() < list.len() {
                        todo = list.to_vec();
                        let index = go::Index::new(files, &self.go);
                        found = self.try_threads(web, &todo, index, find).0;
                    }
                }
                self.go_files
                    .linked(modules, todo.iter().copied().collect());
                let mut found = todo.into_iter().zip(found).peekable();
                let each = list.iter().map(|position| {
                    let own = found.next_if(|(new, _)| new == position);
                    own.map(|(_, found)| found).unwrap_or_default()
                });
                each.collect()
            }
            Engine::Dart => {
                let (index, packages) = dart::index(files);
                self.nominal(web, list, index, |own, local, path, site| {
                    dart::resolve(own, &packages, files, local, path, site)
                })
            }
            Engine::Php => {
                let index = php::Index::new(files);
                self.anew(
                    web,
                    list,
                    index,
                    |own, _| own.begin(),
                    |own, local, path, site| own.resolve(files, local, path, site),
                )
            }
            Engine::Basic => {
                let index = vbnet::index(files);
                self.nominal(web, list, index, |own, local, path, site| {
                    vbnet::resolve(own, files, local, path, site)
                })
            }
            Engine::Lua => {
                // On one thread. Nearly every project meets a limit, and what threads find
                // out cannot be put together, since each numbers its values itself.
                let index = lua::Index::new(files);
                self.in_order(web, list, |_, path, site| index.resolve(path, site))
            }
            Engine::Ruby => {
                // On one thread, since several were no faster.
                let index = ruby::Index::new(files);
                self.in_order(web, list, |local, path, site| {
                    index.resolve(files, local, path, site)
                })
            }
        }
    }

    /// Resolve files on this thread, with one index for all.
    fn in_order(
        &self,
        web: &web::Index<'_, 'a>,
        positions: &[usize],
        find: impl Fn(&Names<'a>, &str, &Value) -> Option<Hit<'a>>,
    ) -> Vec<Resolved<'a>> {
        let each = positions.iter().map(|position| {
            self.file(web, *position, |within, site| {
                find(
                    self.of(within.language.unwrap_or_default()),
                    within.path,
                    site,
                )
            })
        });
        each.collect()
    }

    /// Links of a file depend on what other files declare, never on their links.
    fn nominal(
        &self,
        web: &web::Index<'_, 'a>,
        positions: &[usize],
        index: csharp::nominal::Index<'a>,
        find: impl Fn(&csharp::nominal::Index<'a>, &Names<'a>, &str, &Value) -> Option<Hit<'a>> + Sync,
    ) -> Vec<Resolved<'a>> {
        self.anew(
            web,
            positions,
            index,
            |own, position| own.begin(position),
            find,
        )
    }

    /// Resolve files on several threads. What was found out for one file is forgotten
    /// before the next.
    fn anew<T: Send + Sync, S: Default>(
        &self,
        web: &web::Index<'_, 'a>,
        positions: &[usize],
        index: Resolver<T, S>,
        begin: impl Fn(&Resolver<T, S>, usize) + Sync,
        find: impl Fn(&Resolver<T, S>, &Names<'a>, &str, &Value) -> Option<Hit<'a>> + Sync,
    ) -> Vec<Resolved<'a>> {
        let link = |index: &mut Resolver<T, S>, position: &usize| {
            begin(index, *position);
            self.file(web, *position, |within, site| {
                let local = self.of(within.language.unwrap_or_default());
                find(index, local, within.path, site)
            })
        };
        let new = || Resolver::over(index.tables.clone());
        if self.alone {
            // For tests, from the last file on.
            let mut index = new();
            let done = positions.iter().rev().map(|at| link(&mut index, at));
            let mut done: Vec<_> = done.collect();
            done.reverse();
            return done;
        }
        parallel::map_with(positions, new, link)
    }

    /// Resolve files on several threads. The sites that met a cycle are then resolved
    /// again in order, and all of them if there was a limit. See `Resolver`.
    fn threads<T: Send + Sync, S: Default>(
        &self,
        web: &web::Index<'_, 'a>,
        positions: &[usize],
        index: Resolver<T, S>,
        find: impl Fn(&Resolver<T, S>, &Names<'a>, &str, &Value) -> Option<Hit<'a>> + Sync,
    ) -> Vec<Resolved<'a>> {
        self.try_threads(web, positions, index, find).0
    }

    /// Also whether there was a limit, so that all sites were resolved in order.
    fn try_threads<T: Send + Sync, S: Default>(
        &self,
        web: &web::Index<'_, 'a>,
        positions: &[usize],
        index: Resolver<T, S>,
        find: impl Fn(&Resolver<T, S>, &Names<'a>, &str, &Value) -> Option<Hit<'a>> + Sync,
    ) -> (Vec<Resolved<'a>>, bool) {
        let tables = index.tables;
        let new = || Resolver::over(tables.clone());
        let limit = AtomicBool::new(self.alone);
        let done = parallel::map_with(positions, new, |index, position| {
            if limit.load(Ordering::Relaxed) {
                return None;
            }
            let mut hits = Vec::new();
            let mut language = None;
            let done = self.file(web, *position, |within, site| {
                language = within.language;
                index.cyclic.set(false);
                let local = self.of(language.unwrap_or_default());
                let hit = find(index, local, within.path, site);
                hits.push((hit, index.cyclic.get()));
                hit
            });
            limit.fetch_or(index.ordered.get(), Ordering::Relaxed);
            if !hits.iter().any(|(_, again)| *again) {
                hits = Vec::new();
            }
            Some((done, hits, language))
        });
        let index = new();
        let again = |(position, done): (&usize, Option<FirstTry<'a>>)| {
            let (done, mut hits, language) = done?;
            if hits.is_empty() {
                return Some((done, hits));
            }
            let (path, file) = self.files.at(*position);
            let local = self.of(language.unwrap_or_default());
            let uses = self.files.uses(*position);
            let sites = list(&file["unresolvedReferences"]).chain(list(&uses));
            let mut same = true;
            for (site, (hit, again)) in sites.zip(&mut hits) {
                if !*again {
                    continue;
                }
                let next = find(&index, local, path, site);
                same &= match (&next, &*hit) {
                    (Some(a), Some(b)) => a.same(b),
                    (a, b) => a.is_none() && b.is_none(),
                };
                *hit = next;
            }
            if same {
                hits = Vec::new();
            }
            (!index.ordered.get()).then_some((done, hits))
        };
        let done: Option<Vec<_>> = positions.iter().zip(done).map(again).collect();
        if let Some(done) = done.filter(|_| !limit.into_inner()) {
            let done = done.into_iter().zip(positions).collect();
            let done = parallel::map_owned(done, |_, ((done, hits), position)| {
                if hits.is_empty() {
                    return done;
                }
                let mut hits = hits.into_iter();
                self.file(web, *position, |_, _| hits.next()?.0)
            });
            return (done, false);
        }
        let index = new();
        let done = self.in_order(web, positions, |local, path, site| {
            find(&index, local, path, site)
        });
        (done, true)
    }
}

impl<'a> Snapshot<'a> {
    /// As `engine`, on several threads. What an index knows can decide a type in a
    /// cycle, so each group of files starts with one that knows nothing. The groups
    /// depend only on the files, never on the threads.
    fn jvm(&self, web: &web::Index<'_, 'a>, positions: &[usize]) -> Vec<Resolved<'a>> {
        let files = self.files;
        let first = java::Index::new(files);
        let tables = first.tables();
        let groups: Vec<_> = positions.chunks(GROUP).collect();
        let known = self.jvm.known(tables.outside);
        let old = |group: &[usize]| group.iter().all(|position| known.contains(position));
        let linked = groups.iter().filter(|group| !old(group));
        self.jvm
            .linked(tables.outside, linked.copied().flatten().copied().collect());
        let found = parallel::map(&groups, |group| {
            if old(group) {
                return vec![Resolved::default(); group.len()];
            }
            let index = java::Index::over(tables.clone());
            let each = group.iter().map(|position| {
                let (path, file) = files.at(*position);
                let (mut edges, open) = self.file(web, *position, |within, site| {
                    let language = within.language.unwrap_or_default();
                    index.resolve(self.of(language), within.path, site)
                });
                for site in list(&file["unresolvedReferences"]) {
                    let more = index.overloads(path, site).into_iter();
                    edges.extend(more.filter_map(|hit| hit.edge(file, site)));
                }
                let uses = files.uses(*position);
                let references = list(&file["unresolvedReferences"]);
                for site in references.chain(list(&uses)) {
                    let Some(hit) = index.applied_object(path, site) else {
                        continue;
                    };
                    let mut site = site.clone();
                    site["referenceKind"] = "references".into();
                    edges.extend(hit.edge(file, &site));
                }
                (edges, open)
            });
            each.collect::<Vec<_>>()
        });
        found.into_iter().flatten().collect()
    }

    fn rust(&self, web: &web::Index<'_, 'a>, positions: &[usize]) -> Vec<Resolved<'a>> {
        let local = self.of("rust");
        let first = rustlang::Index::new(self.files);
        let (crates, tables) = (first.crates(), first.tables().clone());
        let known = self.rust_files.known(crates);
        let new = |position: &&usize| !known.contains(position);
        let todo = positions.iter().filter(new).copied().collect();
        self.rust_files.linked(crates, todo);
        let index = || rustlang::Index::over(tables.clone());
        parallel::map_with(positions, index, |index, position| {
            if known.contains(position) {
                return Resolved::default();
            }
            self.file(web, *position, |within, site| {
                index.resolve(self.files, local, within.path, site)
            })
        })
    }
}

/// What an engine finds by file, with several threads or `alone`.
#[cfg(test)]
fn engine_with(files: &Files, engine: Engine, alone: bool) -> Vec<Vec<Link>> {
    let snapshot = Snapshot {
        files,
        names: Names::of(files, indexed),
        go: go::names(files),
        indexes: language_indexes(files),
        empty: Names::default(),
        alone,
        limited: AtomicBool::default(),
        jvm: outside::Run::default(),
        go_files: outside::Run::default(),
        rust_files: outside::Run::default(),
        cc_files: outside::Run::default(),
    };
    let modules = Modules::new(files);
    let web = web::Index::new(&modules, &snapshot.names, &snapshot.indexes);
    let of = |file: &Value| {
        let node = unique(nodes(file).filter(|n| n["kind"] == "file"));
        Engine::of(node.and_then(|n| n["language"].as_str()))
    };
    let own = |position: &usize| of(files.at(*position).1) == Some(engine);
    let list: Vec<_> = (0..files.len()).filter(own).collect();
    let found = snapshot.engine(&web, engine, &list).into_iter();
    found.map(|(edges, _)| edges).collect()
}

/// Rust links by file, found by several threads and by one from the last file on.
#[cfg(test)]
fn engine_in_order(files: &Files) -> (Vec<Vec<Link>>, Vec<Vec<Link>>) {
    let snapshot = Snapshot {
        files,
        names: Names::default(),
        go: Names::default(),
        indexes: language_indexes(files),
        empty: Names::default(),
        alone: false,
        limited: AtomicBool::default(),
        jvm: outside::Run::default(),
        go_files: outside::Run::default(),
        rust_files: outside::Run::default(),
        cc_files: outside::Run::default(),
    };
    let modules = Modules::new(files);
    let web = web::Index::new(&modules, &snapshot.names, &snapshot.indexes);
    let list: Vec<usize> = (0..files.len()).collect();
    let index = rustlang::Index::new(files);
    let order = list.iter().rev().map(|position| {
        let local = snapshot.of("rust");
        let file = snapshot.file(&web, *position, |within, site| {
            index.resolve(files, local, within.path, site)
        });
        file.0
    });
    let mut order: Vec<_> = order.collect();
    order.reverse();
    let threads = snapshot.rust(&web, &list).into_iter();
    (threads.map(|(edges, _)| edges).collect(), order)
}

/// Files that one thread resolves.
enum Task {
    Engine(Engine, Vec<usize>),
    Files(Vec<usize>),
}

pub fn resolve(files: &Files) -> Resolution {
    let links = links(files);
    let owned = |sites: Vec<Cow<Value>>| sites.into_iter().map(Cow::into_owned).collect();
    let open = links.unresolved.into_iter();
    Resolution {
        edges: (links.edges.into_iter())
            .flat_map(Arc::unwrap_or_clone)
            .collect(),
        unresolved: open.map(|(p, s)| (p.to_owned(), owned(s))).collect(),
        renames: links.renames,
    }
}

pub fn links(files: &Files) -> Links<'_> {
    links_of(files, None, &Hooks::default()).0
}

use kept::Kept;
type GiveLinks<'h> = &'h (dyn Fn(usize, Vec<Link>) + Sync);
type GiveNames<'h> = &'h dyn Fn(&BTreeMap<String, String>);

/// What a caller wants to have before all links are done.
#[derive(Default)]
pub struct Hooks<'h> {
    /// Gets the links of a Lean file by its position. No later step asks for them, and as
    /// `Link`s they take more memory than the file.
    pub lean: Option<GiveLinks<'h>>,
    /// Gets the new names of nodes before any link.
    pub renames: Option<GiveNames<'h>>,
    /// Links of files that need no linking. It gets those of the others.
    pub kept: Option<&'h Mutex<Kept>>,
}

/// The links of all files, or those of a part of only Lean files. Then also what has to
/// be known of other files, or `None` if there are links that this cannot find.
pub fn links_of<'a>(
    files: &'a Files,
    part: Option<lean::part::Part>,
    hooks: &Hooks<'_>,
) -> (Links<'a>, Option<lean::part::Asked>) {
    let (only, imports) = part.map(|part| (part.only, part.imports)).unzip();
    phase("resolver tables");
    let snapshot = Snapshot {
        files,
        names: Names::of(files, indexed),
        go: go::names(files),
        indexes: language_indexes(files),
        empty: Names::default(),
        alone: false,
        limited: AtomicBool::default(),
        jvm: outside::Run::default(),
        go_files: outside::Run::default(),
        rust_files: outside::Run::default(),
        cc_files: outside::Run::default(),
    };
    let Snapshot { names, indexes, .. } = &snapshot;
    let modules = Modules::new(files);
    let web = web::Index::new(&modules, names, indexes);
    let mut result = Links {
        renames: web.renames(),
        ..Links::default()
    };
    if let Some(give) = hooks.renames {
        give(&result.renames);
    }
    let copybooks = cobol::Copybooks::new(snapshot.of("cobol"));
    let nix = indexes.contains_key("nix").then(|| nix::Index::new(files));
    let lean = files
        .values()
        .any(|file| file["lean"].is_object())
        .then(|| lean::Index::new(files, imports));
    let sql = sql::Index::new(files);
    let elixir = elixir::Index::new(files);
    let haskell = haskell::Index::new(files);
    let hcl = hcl::Index::new(files);
    let powershell = powershell::Index::new(files);
    let bash = bash::Index::new(files);
    let elisp = elisp::Index::new(files);
    let perl = perl::Index::new(files);
    let terraform = terraform::Index::new(files);
    let ambient = methods::ambient(files);
    let overrides = factories::Overrides::default();

    phase("resolve");
    let mut engines: BTreeMap<Engine, Vec<usize>> = BTreeMap::new();
    let mut plain = Vec::new();
    let mut python = Vec::new();
    let all = || (0..files.len()).collect();
    let positions = only.clone().unwrap_or_else(all);
    let kinds = parallel::map(&positions, |position| {
        let file = files.at(*position).1;
        let node = unique(nodes(file).filter(|n| n["kind"] == "file"));
        Engine::of(node.and_then(|n| n["language"].as_str()))
    });
    for (position, engine) in positions.into_iter().zip(kinds) {
        match engine {
            Some(Engine::Python) if hooks.kept.is_some() && only.is_none() => {
                python.push(position);
            }
            Some(engine) => engines.entry(engine).or_default().push(position),
            None => plain.push(position),
        }
    }
    let kept = hooks.kept.filter(|_| only.is_none());
    let mut kept = kept.map(|kept| kept.lock().expect("no panic"));
    let mut known = Vec::new();
    let mut known_python = Vec::new();
    let every_python = python.clone();
    let mut known_jvm = Vec::new();
    let mut known_go = Vec::new();
    let every_go = engines.get(&Engine::Go).cloned().unwrap_or_default();
    let (mut known_rust, mut known_cc) = (Vec::new(), Vec::new());
    if let Some(kept) = &kept {
        for (list, known) in [(&mut plain, &mut known), (&mut python, &mut known_python)] {
            list.retain(|position| match kept.get(*position) {
                Some(own) => {
                    known.push((*position, own.clone()));
                    false
                }
                None => true,
            });
        }
    }
    if let (Some(kept), Some(list)) = (&kept, engines.get(&Engine::Jvm)) {
        let own = |position: &usize| Some((*position, kept.get(*position)?.clone()));
        known_jvm.extend(list.iter().filter_map(own));
        let same = kept.jvm.same(files.libraries());
        if same && known_jvm.len() == list.len() {
            engines.remove(&Engine::Jvm);
        } else {
            let known = known_jvm.iter().map(|(position, _)| *position);
            snapshot.jvm.start(kept.jvm.outside, known.collect());
        }
    }
    if let Some(kept) = &kept {
        let own = |position: &usize| Some((*position, kept.get(*position)?.clone()));
        known_go.extend(every_go.iter().filter_map(own));
        if known_go.len() == every_go.len() {
            engines.remove(&Engine::Go);
        } else {
            let known = known_go.iter().map(|(position, _)| *position);
            snapshot.go_files.start(kept.go.outside, known.collect());
        }
    }
    if let (Some(kept), Some(list)) = (&kept, engines.get(&Engine::Rust)) {
        let own = |position: &usize| Some((*position, kept.get(*position)?.clone()));
        known_rust.extend(list.iter().filter_map(own));
        if known_rust.len() == list.len() {
            engines.remove(&Engine::Rust);
        } else {
            let known = known_rust.iter().map(|(position, _)| *position);
            snapshot.rust_files.start(kept.crates, known.collect());
        }
    }
    if let (Some(kept), Some(list)) = (&kept, engines.get(&Engine::Cc)) {
        let own = |position: &usize| Some((*position, kept.get(*position)?.clone()));
        known_cc.extend(list.iter().filter_map(own));
        if known_cc.len() == list.len() {
            engines.remove(&Engine::Cc);
        } else {
            let known = known_cc.iter().map(|(position, _)| *position);
            snapshot.cc_files.start(0, known.collect());
        }
    }
    // Declarations tell all that these need of other files.
    let mut linked_nominal = Vec::new();
    for engine in [
        Engine::CSharp,
        Engine::Dart,
        Engine::Swift,
        Engine::Basic,
        Engine::Php,
    ] {
        let Some(kept) = &kept else { break };
        let Some(mut list) = engines.remove(&engine) else {
            continue;
        };
        list.retain(|position| match kept.get(*position) {
            Some(own) => {
                known.push((*position, own.clone()));
                false
            }
            None => true,
        });
        if !list.is_empty() {
            linked_nominal.extend_from_slice(&list);
            engines.insert(engine, list);
        }
    }
    if !python.is_empty() {
        engines.insert(Engine::Python, python.clone());
    }
    let mut tasks: Vec<_> = engines
        .into_iter()
        .map(|(engine, list)| Task::Engine(engine, list))
        .collect();
    // Those of an engine come first, since one of them can take long.
    tasks.extend(plain.chunks(8).map(|list| Task::Files(list.to_vec())));
    let give_lean = hooks.lean;
    let mut done = parallel::map_with(
        &tasks,
        || Shapes::new(names, &modules, &ambient, &overrides),
        |shapes, task| match task {
            Task::Engine(engine, list) => snapshot.engine(&web, *engine, list),
            Task::Files(list) => list
                .iter()
                .map(|position| {
                    let mut known = None;
                    let (edges, open) = snapshot.file(&web, *position, |within, site| {
                        let Within { path, file, .. } = within;
                        let lang = within.language?;
                        let local = snapshot.of(lang);
                        match lang {
                            "typescript" | "tsx" | "javascript" | "jsx" => {
                                if uses::is_use(site) {
                                    return script::resolve(
                                        shapes, &modules, file, path, lang, site,
                                    );
                                }
                                known
                                    .get_or_insert_with(|| Known::new(files, file))
                                    .find(shapes, &modules, path, lang, site)
                            }
                            "sql" => sql.resolve(path, site),
                            "elixir" => elixir.resolve(path, site),
                            "haskell" => haskell.resolve(path, file, site),
                            "hcl" => hcl.resolve(path, site),
                            "powershell" => powershell.resolve(path, site),
                            "bash" => bash.resolve(path, site),
                            "elisp" => elisp.resolve(path, site),
                            "perl" => perl.resolve(path, site),
                            "lean" => lean.as_ref()?.resolve(path, site),
                            "nix" => nix.as_ref()?.resolve(files, path, site),
                            "erlang" => erlang::resolve(files, local, path, file, site),
                            "cfml" => {
                                let other = snapshot.of("cfscript");
                                lexical::resolve_cf(local, other, path, file, site)
                            }
                            "cfscript" => {
                                let other = snapshot.of("cfml");
                                lexical::resolve_cf(local, other, path, file, site)
                            }
                            "cobol" => copybooks.resolve(local, path, site),
                            "arkts" => arkts::resolve(local, path, file, site),
                            "pascal" => pascal::resolve(files, local, path, file, site),
                            "solidity" => solidity::resolve(files, local, path, file, site),
                            "terraform" => terraform.resolve(path, site),
                            "r" | "astro" | "vue" | "svelte" => {
                                lexical::resolve(local, path, file, site)
                            }
                            _ => None,
                        }
                    });
                    let own = files.at(*position).1;
                    match give_lean.filter(|_| own["lean"].is_object()) {
                        Some(give) => {
                            give(*position, edges);
                            (Vec::new(), open)
                        }
                        None => (edges, open),
                    }
                })
                .collect(),
        },
    );
    let limited = snapshot.limited.load(Ordering::Relaxed);
    if limited && !known_python.is_empty() {
        let again = |(task, done): (&mut Task, &mut Vec<_>)| {
            if let Task::Engine(Engine::Python, list) = task {
                list.clone_from(&every_python);
                *done = snapshot.engine(&web, Engine::Python, list);
            }
        };
        tasks.iter_mut().zip(&mut done).for_each(again);
        known_python.clear();
    }
    known.append(&mut known_python);
    if let (Some(kept), Some((outside, linked))) = (&mut kept, snapshot.jvm.done()) {
        kept.jvm = outside::Outside::new(*outside, files.libraries());
        known_jvm.retain(|(position, _)| !linked.contains(position));
        plain.extend(linked);
    }
    known.append(&mut known_jvm);
    if let (Some(kept), Some((modules, linked))) = (&mut kept, snapshot.go_files.done()) {
        kept.go.outside = *modules;
        kept.go.names = snapshot.go_files.names.get().cloned().unwrap_or_default();
        known_go.retain(|(position, _)| !linked.contains(position));
        match snapshot.go_files.limited() {
            true => kept.forget(&every_go),
            false => plain.extend(linked),
        }
    }
    known.append(&mut known_go);
    if let (Some(kept), Some((crates, linked))) = (&mut kept, snapshot.rust_files.done()) {
        kept.crates = *crates;
        known_rust.retain(|(position, _)| !linked.contains(position));
        plain.extend(linked);
    }
    known.append(&mut known_rust);
    if let (Some(_), Some((_, linked))) = (&kept, snapshot.cc_files.done()) {
        known_cc.retain(|(position, _)| !linked.contains(position));
        plain.extend(linked);
    }
    known.append(&mut known_cc);
    plain.append(&mut linked_nominal);
    result.edges.resize_with(files.len(), Part::default);
    for (task, done) in tasks.iter().zip(done) {
        let (Task::Engine(_, list) | Task::Files(list)) = task;
        for (position, (edges, open)) in list.iter().zip(done) {
            result.edges[*position] = edges.into();
            if !open.is_empty() {
                result.unresolved.insert(files.at(*position).0, open);
            }
        }
    }
    if let Some(kept) = &mut kept {
        let given = parallel::map(&known, |(position, own)| own.give(files.at(*position).1));
        for ((position, _), (edges, open)) in known.iter().zip(given) {
            result.edges[*position] = edges;
            if !open.is_empty() {
                result.unresolved.insert(files.at(*position).0, open);
            }
        }
        match limited {
            true => kept.forget(&every_python),
            false => plain.append(&mut python),
        }
        kept.keep(files, &plain, &result);
    }
    drop(kept);
    if indexes.contains_key("erlang") {
        let extra = erlang_behaviour::edges(files, &result.edges);
        result
            .edges
            .push(extra.into_iter().map(Link::from).collect::<Vec<_>>().into());
    }
    if nix.is_some() {
        let extra = nix_options::edges(files);
        result
            .edges
            .push(extra.into_iter().map(Link::from).collect::<Vec<_>>().into());
    }
    let pages = page::edges(files);
    if !pages.is_empty() {
        result.edges.push(pages.into());
    }
    let builds = builds::edges(files);
    if !builds.is_empty() {
        result.edges.push(builds.into());
    }
    phase("synthesize");
    let asked = lean.filter(|_| only.is_some()).map(|lean| lean.asked());
    // These take more than what comes next.
    drop(web);
    drop((
        overrides, modules, sql, elixir, haskell, hcl, powershell, bash, elisp, perl, terraform,
        copybooks, nix, ambient,
    ));
    drop(snapshot);
    let ids = Ids::new(files);
    server::apply(files, &ids, &mut result);
    let extra = synth::edges(files, &ids, &result.edges);
    let asked = asked
        .filter(|_| extra.is_empty() && result.renames.is_empty())
        .filter(|_| {
            result.edges[files.len()..]
                .iter()
                .all(|part| part.is_empty())
        });
    result.edges.push(extra.into());
    (result, asked)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_pair_only_with_units_in_their_own_directory() {
        let file = |path: &str| json!({"nodes":[{"id":path,"kind":"file","language":"pascal","startLine":1}],"unresolvedReferences":[]});
        let mut files = Files::from(
            ["a/UI.pas", "b/UI.dfm", "a/UI.FMX"].map(|path| (path.to_string(), file(path))),
        );
        let paired = resolve(&files);
        assert_eq!(paired.edges.len(), 1);
        assert_eq!(paired.edges[0]["source"], "a/UI.pas");
        assert_eq!(paired.edges[0]["target"], "a/UI.FMX");
        files.remove("a/UI.pas");
        assert!(resolve(&files).edges.is_empty());
    }

    fn site(kind: &str, name: &str, line: u64, column: u64) -> Value {
        json!({"fromNodeId":"caller", "referenceKind":kind, "referenceName":name,
               "line":line, "column":column})
    }

    #[test]
    fn local_calls_keep_sites_and_decline_duplicate_declarations() {
        let function = json!({"id":"f","kind":"function","language":"typescript","name":"f","qualifiedName":"f"});
        let dynamic = site("calls", "table[key]", 3, 1);
        let mut files = Files::from([(
            "a.ts".into(),
            json!({
                "nodes":[{"kind":"file","language":"typescript"},function],
                "unresolvedReferences":[site("calls","f",2,1),site("calls","f",2,6),dynamic]
            }),
        )]);
        let result = resolve(&files);
        assert_eq!(result.edges.len(), 2);
        assert_eq!(result.edges[0]["target"], "f");
        assert_eq!(result.edges[1]["column"], 6);
        assert_eq!(result.unresolved["a.ts"], vec![dynamic]);
        files.get_mut("a.ts").unwrap()["nodes"]
            .as_array_mut()
            .unwrap()
            .push(function);
        assert_eq!(resolve(&files).unresolved["a.ts"].len(), 3);
    }

    /// Sites of a name share one answer, but not if the place decides.
    #[test]
    fn a_repeated_name_can_mean_the_nearest_declaration() {
        let f = |line: u64| {
            json!({"id":format!("f{line}"),"kind":"function","language":"typescript",
                "name":"f","qualifiedName":"f","filePath":"a.ts","startLine":line,"endLine":line})
        };
        let own = json!({"kind":"file","language":"typescript","filePath":"a.ts"});
        let calls = [2, 90, 3, 91].map(|line| site("calls", "f", line, 1));
        let file = json!({"nodes":[own, f(1), f(92)], "unresolvedReferences":calls});
        let near = resolve(&Files::from([("a.ts".into(), file)]));
        let targets: Vec<_> = near.edges.iter().map(|e| e.target.as_str()).collect();
        assert_eq!(targets, [Some("f1"), Some("f92"), Some("f1"), Some("f92")]);

        let g = json!({"id":"g","kind":"function","language":"typescript","name":"g",
            "qualifiedName":"g","filePath":"b.ts","isExported":true,"startLine":1,"endLine":1});
        let import = json!({"id":"i","kind":"import","language":"typescript","name":"./b",
            "signature":"import { g } from './b';","filePath":"a.ts","startLine":1,"endLine":1});
        let mut sites = vec![site("imports", "g", 1, 9)];
        sites.extend([2, 90].map(|line| site("calls", "g", line, 1)));
        let other = json!({"kind":"file","language":"typescript","filePath":"b.ts"});
        let far = resolve(&Files::from([
            (
                "a.ts".into(),
                json!({"nodes":[own, import], "unresolvedReferences":sites}),
            ),
            (
                "b.ts".into(),
                json!({"nodes":[other, g], "unresolvedReferences":[]}),
            ),
        ]));
        let calls: Vec<_> = far.edges.iter().filter(|e| e.kind == "calls").collect();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|e| e.target == "g") && calls[0].line != calls[1].line);
        assert!(Arc::ptr_eq(&calls[0].how, &calls[1].how));
    }

    #[test]
    fn unbound_call_requires_one_top_level_function() {
        let mut files = Files::from([
            (
                "use.js".into(),
                json!({"nodes":[{"kind":"file","language":"javascript"}],"unresolvedReferences":[site("calls","tool",2,3)]}),
            ),
            (
                "common.cjs".into(),
                json!({"nodes":[{"name":"tool","kind":"function","language":"javascript","qualifiedName":"tool","id":"f"}]}),
            ),
        ]);
        assert_eq!(
            resolve(&files).edges[0]["metadata"],
            json!({"confidence":0.9,"resolvedBy":"exact-match","refName":"tool"})
        );
        files.insert("other.js".into(), files["common.cjs"].clone());
        assert!(resolve(&files).edges.is_empty());
        files.remove("other.js");
        files.get_mut("common.cjs").unwrap()["nodes"][0]["qualifiedName"] = "outer::tool".into();
        assert!(resolve(&files).edges.is_empty());
    }

    #[test]
    fn type_only_imports_bind_without_authorizing_calls() {
        for clause in ["type { f as g }", "{ value, type f as g }", "{ type g }"] {
            let signature = format!("import {clause} from './lib';");
            let source = json!({"nodes":[{"kind":"file","language":"typescript"},
                {"kind":"import","name":"./lib","startLine":1,"endLine":1,"signature":signature}],
                "unresolvedReferences":[site("imports","g",1,16),site("calls","g",2,0)]});
            let original = if clause.contains(" as ") { "f" } else { "g" };
            let target = json!({"nodes":[{"id":"export","name":original,"kind":"function","qualifiedName":original,"isExported":true}]});
            let result = resolve(&Files::from([
                ("a.ts".into(), source),
                ("lib.ts".into(), target),
            ]));
            assert_eq!(result.edges.len(), 1);
            assert_eq!(result.edges[0]["kind"], "imports");
            assert_eq!(result.edges[0]["target"], "export");
            assert_eq!(
                result.edges[0]["metadata"]["resolvedBy"],
                if original == "g" {
                    "exact-match"
                } else {
                    "import"
                }
            );
        }
        let ordinary = json!({"signature":"import { type as g } from './lib';","name":"./lib"});
        assert_eq!(
            select(&clauses(&ordinary), "g"),
            Some(("type", Binding::Value))
        );
    }

    #[test]
    fn named_alias_requires_a_unique_exported_target() {
        let source = json!({
            "nodes":[{"kind":"file","language":"typescript"},
                {"kind":"import","id":"binding","name":"../lib","startLine":1,"endLine":1,
                 "startColumn":0,"signature":"import { f as g } from '../lib';"}],
            "unresolvedReferences":[site("imports","../lib",1,0),site("imports","g",1,14),
                                    site("calls","g",2,0)]
        });
        let target = json!({"nodes":[{"id":"f","kind":"function","qualifiedName":"f",
                                      "isExported":true}]});
        let mut files = Files::from([
            ("src/a.ts".into(), source),
            ("lib.ts".into(), target.clone()),
        ]);
        let result = resolve(&files);
        assert!(result.unresolved.is_empty());
        assert_eq!(result.edges[0]["target"], "binding");
        assert_eq!(result.edges[1]["target"], "f");
        assert_eq!(result.edges[2]["metadata"]["resolvedBy"], "import");
        files.get_mut("lib.ts").unwrap()["nodes"][0]["isExported"] = false.into();
        assert_eq!(resolve(&files).edges.len(), 1);
        files.insert("lib/index.ts".into(), target);
        // The private direct declaration still shadows the exported index entry.
        assert_eq!(resolve(&files).edges.len(), 1);
        files.get_mut("lib.ts").unwrap()["nodes"][0]["isExported"] = true.into();
        assert_eq!(resolve(&files), result);
    }

    fn caller(language: &str, spec: &str) -> Value {
        json!({
            "nodes":[{"kind":"file","language":language},
                {"kind":"import","id":"binding","name":spec,"startLine":1,"endLine":1,
                 "startColumn":0,"signature":format!("import {{ render }} from '{spec}';")}],
            "unresolvedReferences":[site("imports",spec,1,0),site("imports","render",1,9),
                                    site("calls","render",2,0)]
        })
    }

    fn check(files: &Files, expected: &[&str]) {
        let result = resolve(files);
        assert!(result.unresolved.is_empty());
        assert_eq!(result.edges.len(), expected.len() * 3);
        for (edges, target) in result.edges.as_chunks::<3>().0.iter().zip(expected) {
            assert_eq!(edges[0]["target"], "binding");
            assert_eq!(edges[1]["target"], *target);
            assert_eq!(edges[2]["target"], *target);
        }
        let bytes = serde_json::to_vec(files).unwrap();
        assert_eq!(resolve(&serde_json::from_slice(&bytes).unwrap()), result);
    }

    #[test]
    fn javascript_and_jsx_select_distinct_candidates_across_deletions() {
        let mut files = Files::from([
            ("a.js".into(), caller("javascript", "./view")),
            ("b.jsx".into(), caller("jsx", "./view")),
            ("c.ts".into(), caller("typescript", "./view")),
            ("d.js".into(), caller("javascript", "./view.ts")),
        ]);
        for id in [
            "view.ts",
            "view.js",
            "view.jsx",
            "view.mjs",
            "view.cjs",
            "view/index.js",
            "view/index.jsx",
        ] {
            files.insert(
                id.into(),
                json!({"nodes":[{"kind":"function","id":id,"name":"render",
                    "qualifiedName":"render","isExported":true}]}),
            );
        }
        check(&files, &["view.js", "view.jsx", "view.ts", "view.ts"]);
        files.remove("view.ts");
        assert_eq!(resolve(&files).unresolved["d.js"].len(), 2);
        files.remove("d.js");
        check(&files, &["view.js", "view.jsx", "view.js"]);
        files.remove("view.js");
        check(&files, &["view.jsx", "view.jsx", "view.jsx"]);
        files.remove("view.jsx");
        for target in ["view.mjs", "view.cjs", "view/index.js"] {
            check(&files, &[target, "view/index.jsx", "view/index.js"]);
            files.remove(target);
        }
        assert_eq!(resolve(&files).unresolved["c.ts"].len(), 2);
        files.remove("c.ts");
        check(&files, &["view/index.jsx", "view/index.jsx"]);
        files.remove("view/index.jsx");
        let result = resolve(&files);
        assert_eq!(result.unresolved["a.js"].len(), 2);
        assert_eq!(result.unresolved["b.jsx"].len(), 2);
    }

    #[test]
    fn javascript_does_not_skip_a_private_function_or_infer_typescript() {
        let mut files = Files::from([
            ("a.js".into(), caller("javascript", "./view")),
            (
                "view.js".into(),
                json!({"nodes":[{"kind":"function","id":"private",
                    "qualifiedName":"render","isExported":false}]}),
            ),
        ]);
        for id in ["view.ts", "view.jsx"] {
            files.insert(
                id.into(),
                json!({"nodes":[{"kind":"function","id":id,"qualifiedName":"render",
                    "isExported":true}]}),
            );
        }
        assert_eq!(resolve(&files).unresolved["a.js"].len(), 2);
        files.remove("view.js");
        check(&files, &["view.jsx"]);
        files.remove("view.jsx");
        assert_eq!(resolve(&files).unresolved["a.js"].len(), 2);
    }

    #[test]
    fn named_imports_follow_caller_order_across_removals_and_reload() {
        let mut files = Files::from([
            ("src/a.ts".into(), caller("typescript", "./view")),
            ("src/b.tsx".into(), caller("tsx", "./view")),
            ("src/c.ts".into(), caller("typescript", "./view.tsx")),
            ("src/d.tsx".into(), caller("tsx", "./view.ts")),
        ]);
        for id in ["view.ts", "view.tsx", "view/index.ts", "view/index.tsx"] {
            let language = if id.ends_with(".tsx") {
                "tsx"
            } else {
                "typescript"
            };
            files.insert(
                format!("src/{id}"),
                json!({"nodes":[{"kind":"file","language":language},
                    {"kind":"function","id":id,"name":"render",
                     "qualifiedName":"render","isExported":true}]}),
            );
        }
        check(&files, &["view.ts", "view.tsx", "view.tsx", "view.ts"]);
        files.remove("src/view.ts");
        assert_eq!(resolve(&files).unresolved["src/d.tsx"].len(), 2);
        files.remove("src/d.tsx");
        check(&files, &["view.tsx", "view.tsx", "view.tsx"]);
        files.remove("src/view.tsx");
        assert_eq!(resolve(&files).unresolved["src/c.ts"].len(), 2);
        files.remove("src/c.ts");
        check(&files, &["view/index.ts", "view/index.tsx"]);
        files.remove("src/view/index.tsx");
        check(&files, &["view/index.ts", "view/index.ts"]);
    }

    #[test]
    fn relative_candidates_precede_literal_paths_and_stop_at_repository_root() {
        let mut files = Files::new();
        for path in ["lib.js", "lib.js.ts", "lib.d.ts", "lib/index.ts"] {
            files.insert(path.into(), json!(path));
        }
        let lookup = |spec| script_module(&files, "src/page.ts", spec, "typescript");
        assert_eq!(lookup("../lib.js"), files.get("lib.js.ts"));
        assert_eq!(lookup("../lib"), files.get("lib.d.ts"));
        assert_eq!(lookup("../lib/index.ts"), files.get("lib/index.ts"));
        assert_eq!(lookup("../../lib"), None);
        assert_eq!(lookup("lib"), None);
    }
}

#[cfg(test)]
mod threads_tests;
