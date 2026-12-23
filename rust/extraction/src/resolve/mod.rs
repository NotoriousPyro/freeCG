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
    collections::{BTreeMap, BTreeSet},
    marker::PhantomData,
    sync::Arc,
};

use crate::files::FastMap;
pub use crate::files::Files;
use crate::parallel;

#[derive(Debug, Default, PartialEq)]
pub struct Resolution {
    /// Decoder edge shape, with the reference resolver's metadata.
    pub edges: Vec<Link>,
    /// Original unresolvedReferences grouped by owning file (filePath is optional).
    pub unresolved: BTreeMap<String, Vec<Value>>,
    /// Names of routes that depend on other files, by node id.
    pub renames: BTreeMap<String, String>,
}

/// A resolution that borrows the sites of the snapshot.
#[derive(Default)]
pub struct Links<'a> {
    /// Edges in order, in parts that several threads can read.
    pub edges: Vec<Vec<Link>>,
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
                metadata,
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
    // Match EXTENSION_RESOLUTION in src/resolution/import-resolver.ts.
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
pub use link::{How, Link};
mod outline;
pub mod table;
pub(crate) use outline::Outline;
use table::{Ids, Names, Test};
mod ccpp;
pub(crate) use ccpp::{annotate as annotate_ccpp, later_cpp, prepare as prepare_ccpp};
mod csharp;
pub(crate) use csharp::{annotate as annotate_csharp, annotate_msbuild};
pub(crate) use dart::{annotate as annotate_dart, mend as mend_dart};
pub(crate) use swift::annotate as annotate_swift;
mod dynamic;
mod elixir;
mod erlang;
mod erlang_behaviour;
mod haskell;
pub(crate) use erlang_behaviour::annotate_erlang;
mod factories;
mod go;
mod java;
mod kotlin;
pub(crate) use kotlin::mend as mend_kotlin;
mod scala;
pub(crate) use java::annotate as annotate_jvm;
pub mod lean;
pub(crate) use scala::mend as mend_scala;
mod lexical;
mod nix;
mod sql;
mod vbnet;
pub(crate) use vbnet::annotate as annotate_vbnet;
mod arkts;
mod cobol;
pub(crate) use arkts::annotate as annotate_arkts;
mod objc;
pub(crate) use objc::{annotate as annotate_objc, prepare as prepare_objc};
mod pascal;
mod php;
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
mod script;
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

// The kernel can extract just the first string of a concatenation. Check the
// entire argument before trusting the extracted module name.
fn static_require(import: &Value) -> Option<&str> {
    let name = import["name"].as_str()?;
    let arg = import["signature"]
        .as_str()?
        .strip_prefix("require")?
        .trim()
        .strip_prefix('(')?
        .strip_suffix(')')?
        .trim();
    if let Some(literal) = quoted(arg) {
        return (literal == name && !name.is_empty()).then_some(name);
    }
    let path = arg.strip_prefix("script.")?;
    (path.split('.').all(identifier) && path.rsplit('.').next()? == name).then_some(name)
}

fn lua_module<'a>(
    files: &'a Files,
    path: &str,
    import: &Value,
    for_call: bool,
) -> Option<&'a Value> {
    let base = static_require(import)?.replace('.', "/");
    let suffixes = [".lua", ".luau", "/init.lua", "/init.luau"].map(|s| format!("{base}{s}"));
    let mut call_target = None;
    for suffix in suffixes {
        let mut candidates = files.iter().filter(|(candidate, _)| {
            candidate
                .strip_suffix(&suffix)
                .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
        });
        let Some((candidate, module)) = candidates.next() else {
            continue;
        };
        // Preserve uncertainty when more than one path has the same suffix.
        if candidates.next().is_some() {
            return None;
        }
        if candidate == path {
            continue;
        }
        // The import resolver prefers a direct file to an init file. A
        // receiver call still requires a unique module across all suffixes.
        if !for_call {
            return Some(module);
        }
        if call_target.replace(module).is_some() {
            return None;
        }
    }
    call_target
}

fn luau<'a>(files: &'a Files, path: &str, file: &Value, site: &Value) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let imports = nodes(file).filter(|n| n["kind"] == "import");
    match site["referenceKind"].as_str()? {
        "imports" => {
            let import = unique(imports.filter(|n| {
                n["name"] == name
                    && n["startLine"] == site["line"]
                    && n["startColumn"] == site["column"]
            }))?;
            let module = lua_module(files, path, import, false)?;
            Some(Hit::imported(unique(
                nodes(module).filter(|n| n["kind"] == "file"),
            )?))
        }
        "calls" => {
            let (receiver, method) = name.split_once(['.', ':'])?;
            if !identifier(receiver) || !identifier(method) {
                return None;
            }
            let var =
                unique(nodes(file).filter(|n| n["kind"] == "variable" && n["name"] == receiver))?;
            let signature = var["signature"].as_str()?.strip_prefix('=')?.trim();
            let import =
                unique(imports.filter(|n| {
                    n["signature"] == signature && n["startLine"] == var["startLine"]
                }))?;
            let position = |n: &Value| Some((n["startLine"].as_u64()?, n["startColumn"].as_u64()?));
            if position(var)? >= position(import)?
                || position(import)? >= (site["line"].as_u64()?, site["column"].as_u64()?)
            {
                return None;
            }
            let module = lua_module(files, path, import, true)?;
            let node =
                unique(nodes(module).filter(|n| n["kind"] == "method" && n["name"] == method))?;
            Some(Hit {
                node,
                strategy: "instance-method",
                confidence: 0.7,
            })
        }
        _ => None,
    }
}

// Keep the script family and Go package index separate. Lean, SQL, Elixir and
// Haskell have
// indexes of their own, and no other language can mean one of their names. All other
// language slices share the same per-language declaration lookup.
fn language_indexes(files: &Files) -> BTreeMap<&str, Names<'_>> {
    let named = |n: &Value| n["kind"] != "import" && !web::synthetic(n) && !server::twin(n);
    let batches = parallel::ranges(files.len(), 128);
    let found = parallel::map(&batches, |batch| {
        let mut languages = BTreeSet::new();
        let nodes = batch.clone().flat_map(|i| {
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
                    | "luau"
                    | "terraform"
                    | "sql"
                    | "lean"
                    | "elixir"
                    | "haskell"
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
            _ => return None,
        })
    }
}

/// Edges and open sites of one file.
type Resolved<'a> = (Vec<Link>, Vec<Cow<'a, Value>>);

/// The file of a site. A site from `Files::uses` can live shorter than the snapshot.
#[derive(Clone, Copy)]
struct Within<'s, 'a> {
    path: &'a str,
    file: &'a Value,
    language: Option<&'a str>,
    lives: PhantomData<&'s &'a ()>,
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

    /// Resolve all files of one engine in order. Limits on its work can make a
    /// result depend on what it already knows.
    fn engine(
        &self,
        web: &web::Index<'_, 'a>,
        engine: Engine,
        list: &[usize],
    ) -> Vec<Resolved<'a>> {
        let files = self.files;
        let run = |find: &dyn Fn(&Names<'a>, &str, &Value) -> Option<Hit<'a>>| {
            list.iter()
                .map(|position| {
                    self.file(web, *position, |within, site| {
                        let language = within.language.unwrap_or_default();
                        find(self.of(language), within.path, site)
                    })
                })
                .collect()
        };
        match engine {
            Engine::ObjC => {
                let index = objc::Index::new(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::CSharp => {
                let index = csharp::index(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Cc => {
                let index = ccpp::Index::new(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Jvm => {
                let index = java::Index::new(files);
                let mut found = run(&|local, path, site| index.resolve(local, path, site));
                for (position, (edges, _)) in list.iter().zip(&mut found) {
                    let (path, file) = files.at(*position);
                    for site in self::list(&file["unresolvedReferences"]) {
                        let more = index.overloads(path, site).into_iter();
                        edges.extend(more.filter_map(|hit| hit.edge(file, site)));
                    }
                    let uses = files.uses(*position);
                    let references = self::list(&file["unresolvedReferences"]);
                    for site in references.chain(self::list(&uses)) {
                        let Some(hit) = index.applied_object(path, site) else {
                            continue;
                        };
                        let mut site = site.clone();
                        site["referenceKind"] = "references".into();
                        edges.extend(hit.edge(file, &site));
                    }
                }
                found
            }
            Engine::Rust => self.rust(web, list),
            Engine::Python => {
                let index = python::Index::new(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Go => {
                let index = go::Index::new(files, &self.go);
                run(&|_, path, site| index.resolve(path, site))
            }
            Engine::Dart => {
                let index = dart::index(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Swift => {
                let index = swift::index(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Php => {
                let index = php::Index::new(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
            Engine::Basic => {
                let index = vbnet::index(files);
                run(&|local, path, site| vbnet::resolve(&index, files, local, path, site))
            }
            Engine::Ruby => {
                let index = ruby::Index::new(files);
                run(&|local, path, site| index.resolve(files, local, path, site))
            }
        }
    }
}

impl<'a> Snapshot<'a> {
    /// As `engine`, on several threads. Only the sites whose types depend on
    /// what was known before are then resolved in order.
    fn rust(&self, web: &web::Index<'_, 'a>, positions: &[usize]) -> Vec<Resolved<'a>> {
        let local = self.of("rust");
        let first = rustlang::Index::new(self.files);
        let tables = first.tables();
        let sites = |position: usize| {
            let (path, file) = self.files.at(position);
            (
                path,
                &file["unresolvedReferences"],
                self.files.uses(position),
            )
        };
        let new = || rustlang::Index::over(tables.clone());
        let mut found = parallel::map_with(positions, new, |index, position| {
            let (path, references, uses) = sites(*position);
            let hits = list(references).chain(list(&uses)).map(|site| {
                let hit = index.resolve(self.files, local, path, site);
                (hit, index.cyclic())
            });
            (hits.collect::<Vec<_>>(), index.ordered())
        });
        let mut ordered = found.iter().any(|(_, ordered)| *ordered);
        for all in [false, true] {
            if all && !ordered {
                break;
            }
            let index = new();
            for (position, (hits, _)) in positions.iter().zip(&mut found) {
                let (path, references, uses) = sites(*position);
                let sites = list(references).chain(list(&uses));
                for (site, (hit, _)) in sites.zip(hits).filter(|(_, h)| all || h.1) {
                    *hit = index.resolve(self.files, local, path, site);
                }
            }
            ordered |= index.ordered();
        }
        let done = found.into_iter().zip(positions).collect();
        parallel::map_owned(done, |_, ((hits, _), position)| {
            let mut hits = hits.into_iter();
            self.file(web, *position, |_, _| hits.next()?.0)
        })
    }
}

/// Rust links by file, found by several threads and by one.
#[cfg(test)]
fn engine_in_order(files: &Files) -> (Vec<Vec<Link>>, Vec<Vec<Link>>) {
    let snapshot = Snapshot {
        files,
        names: Names::default(),
        go: Names::default(),
        indexes: language_indexes(files),
        empty: Names::default(),
    };
    let modules = Modules::new(files);
    let web = web::Index::new(&modules, &snapshot.names, &snapshot.indexes);
    let list: Vec<usize> = (0..files.len()).collect();
    let index = rustlang::Index::new(files);
    let order = list.iter().map(|position| {
        let local = snapshot.of("rust");
        let file = snapshot.file(&web, *position, |within, site| {
            index.resolve(files, local, within.path, site)
        });
        file.0
    });
    let order = order.collect();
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
        edges: links.edges.into_iter().flatten().collect(),
        unresolved: open.map(|(p, s)| (p.to_owned(), owned(s))).collect(),
        renames: links.renames,
    }
}

pub fn links(files: &Files) -> Links<'_> {
    links_of(files, None, &Hooks::default()).0
}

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
    let terraform = terraform::Index::new(files);
    let ambient = methods::ambient(files);
    let overrides = factories::Overrides::default();

    phase("resolve");
    let mut engines: BTreeMap<Engine, Vec<usize>> = BTreeMap::new();
    let mut plain = Vec::new();
    let all = || (0..files.len()).collect();
    let positions = only.clone().unwrap_or_else(all);
    let kinds = parallel::map(&positions, |position| {
        let file = files.at(*position).1;
        let node = unique(nodes(file).filter(|n| n["kind"] == "file"));
        Engine::of(node.and_then(|n| n["language"].as_str()))
    });
    for (position, engine) in positions.into_iter().zip(kinds) {
        match engine {
            Some(engine) => engines.entry(engine).or_default().push(position),
            None => plain.push(position),
        }
    }
    let mut tasks: Vec<_> = engines
        .into_iter()
        .map(|(engine, list)| Task::Engine(engine, list))
        .collect();
    // Those of an engine come first, since one of them can take long.
    tasks.extend(plain.chunks(8).map(|list| Task::Files(list.to_vec())));
    let give_lean = hooks.lean;
    let done = parallel::map_with(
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
                            "luau" => luau(files, path, file, site),
                            "lua" => luau(files, path, file, site)
                                .or_else(|| lexical::resolve(local, path, file, site)),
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
    result.edges.resize_with(files.len(), Vec::new);
    for (task, done) in tasks.iter().zip(done) {
        let (Task::Engine(_, list) | Task::Files(list)) = task;
        for (position, (edges, open)) in list.iter().zip(done) {
            result.edges[*position] = edges;
            if !open.is_empty() {
                result.unresolved.insert(files.at(*position).0, open);
            }
        }
    }
    if indexes.contains_key("erlang") {
        let extra = erlang_behaviour::edges(files, &result.edges);
        result
            .edges
            .push(extra.into_iter().map(Link::from).collect());
    }
    if nix.is_some() {
        let extra = nix_options::edges(files);
        result
            .edges
            .push(extra.into_iter().map(Link::from).collect());
    }
    phase("synthesize");
    let asked = lean.filter(|_| only.is_some()).map(|lean| lean.asked());
    // These take more than what comes next.
    drop(web);
    drop((
        overrides, modules, sql, elixir, haskell, terraform, copybooks, nix, ambient,
    ));
    drop(snapshot);
    let ids = Ids::new(files);
    server::apply(files, &ids, &mut result);
    let extra = synth::edges(files, &ids, &result.edges);
    let asked = asked
        .filter(|_| extra.is_empty() && result.renames.is_empty())
        .filter(|_| result.edges[files.len()..].iter().all(Vec::is_empty));
    result.edges.push(extra);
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

    #[test]
    fn luau_receiver_must_bind_to_a_unique_static_module() {
        let source = json!({
            "nodes":[{"kind":"file","language":"luau"},
                {"kind":"variable","name":"m","startLine":1,"startColumn":6,
                 "signature":"= require(script.Parent.math)"},
                {"kind":"import","name":"math","startLine":1,"startColumn":10,
                 "signature":"require(script.Parent.math)"},
                {"kind":"import","name":"math","startLine":2,"startColumn":0,
                 "signature":"require(\"math\" .. suffix)"}],
            "unresolvedReferences":[site("imports","math",1,10),site("imports","math",2,0),
                                    site("calls","m.double",3,0),site("calls","x.double",3,12)]
        });
        let module = json!({"nodes":[{"kind":"file","id":"math"},
            {"kind":"method","name":"double","id":"M::double"}]});
        let mut files = Files::from([
            ("use.luau".into(), source),
            ("math.luau".into(), module.clone()),
        ]);
        let result = resolve(&files);
        assert_eq!(result.edges.len(), 2);
        assert_eq!(result.edges[0]["target"], "math");
        assert_eq!(result.edges[1]["target"], "M::double");
        assert_eq!(result.unresolved["use.luau"].len(), 2);
        files.insert("other/math/init.lua".into(), module.clone());
        let ambiguous = resolve(&files);
        assert_eq!(ambiguous.edges.len(), 1);
        assert_eq!(ambiguous.edges[0]["kind"], "imports");
        files.insert("other/math.luau".into(), module);
        assert!(resolve(&files).edges.is_empty());
    }

    #[test]
    fn dotted_string_require_resolves_init_file() {
        let files = Files::from([
            (
                "use.luau".into(),
                json!({
                    "nodes":[{"kind":"file","language":"luau"},
                        {"kind":"import","name":"pkg.math","startLine":1,"startColumn":0,
                         "signature":"require('pkg.math')"}],
                    "unresolvedReferences":[site("imports","pkg.math",1,0)]
                }),
            ),
            (
                "src/pkg/math/init.luau".into(),
                json!({"nodes":[{"kind":"file","id":"math"}]}),
            ),
        ]);
        assert_eq!(resolve(&files).edges[0]["target"], "math");
    }
}
