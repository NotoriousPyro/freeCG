// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/erlang.ts, together with the parts
//! of SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns and
//! signature limits count UTF-16 code units. A limit that splits a surrogate
//! pair leaves U+FFFD, since a Rust string cannot hold half of one.
//!
//! The grammar gives every clause its own `fun_decl`, so clauses are merged
//! here. Types parse as calls, so forms that hold types are not searched.

use crate::trees::Fields;
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Longest signature of a function specification or record.
const LONG_SIGNATURE: usize = 300;
/// Longest signature of a type, macro or import.
const SHORT_SIGNATURE: usize = 200;

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn field<'t>(node: Node<'t>, name: &'static str) -> Option<Node<'t>> {
    node.field(name)
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Collapse whitespace runs and keep at most `limit` UTF-16 units.
fn collapse(text: &str, limit: usize) -> String {
    // Bound temporary storage even for very long specs or macro bodies.
    let mut out = String::with_capacity(text.len().min(limit));
    let mut remaining = limit;
    let mut space = false;
    for c in text.chars() {
        if remaining == 0 {
            break;
        }
        if is_space(c) {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            remaining -= 1;
            space = false;
            if remaining == 0 {
                break;
            }
        }
        if remaining < c.len_utf16() {
            out.push(char::REPLACEMENT_CHARACTER);
            break;
        }
        out.push(c);
        remaining -= c.len_utf16();
    }
    out
}

/// Atom text without the quotes of a quoted atom.
fn unquote(text: &str) -> &str {
    text.strip_prefix('\'')
        .and_then(|t| t.strip_suffix('\''))
        .unwrap_or(text)
}

/// Drop one optional whitespace character.
fn skip_space(text: &str) -> &str {
    text.strip_prefix(is_space).unwrap_or(text)
}

/// One comment line without its markers. The reference applies the markers of
/// every language in this order, so `%% * x` loses its bullet.
fn strip_markers(line: &str) -> &str {
    let mut line = line;
    if let Some(rest) = line.strip_prefix("//") {
        line = skip_space(rest.strip_prefix(['/', '!']).unwrap_or(rest));
    }
    for marker in ["--", "#"] {
        line = line.strip_prefix(marker).map_or(line, skip_space);
    }
    if line.starts_with('%') {
        line = skip_space(line.trim_start_matches('%'));
    }
    line.trim_start_matches(is_space)
        .strip_prefix('*')
        .map_or(line, skip_space)
}

/// A comment ends at a line feed, but JavaScript sees other line ends in it.
fn clean_comment(comment: &str) -> String {
    let text: String = trim(comment)
        .split_inclusive(['\r', '\u{2028}', '\u{2029}'])
        .map(strip_markers)
        .collect();
    trim(&text).to_string()
}

/// Macros the compiler defines, which have no `-define` to refer to.
fn is_predefined(name: &str) -> bool {
    matches!(
        name,
        "MODULE"
            | "MODULE_STRING"
            | "FILE"
            | "LINE"
            | "MACHINE"
            | "FUNCTION_NAME"
            | "FUNCTION_ARITY"
            | "OTP_RELEASE"
            | "FEATURE_AVAILABLE"
            | "FEATURE_ENABLED"
    )
}

/// Whether a function takes what it really calls as module, function and
/// argument list parameters.
fn takes_mfa(module: Option<&str>, function: &str) -> bool {
    match module {
        None | Some("erlang") => matches!(
            function,
            "spawn" | "spawn_link" | "spawn_monitor" | "spawn_opt" | "apply"
        ),
        Some("proc_lib") => matches!(
            function,
            "spawn" | "spawn_link" | "spawn_opt" | "start" | "start_link"
        ),
        Some("timer") => matches!(function, "apply_after" | "apply_interval"),
        Some("rpc") => matches!(function, "call" | "cast" | "async_call"),
        Some("erpc") => matches!(function, "call" | "cast"),
        _ => false,
    }
}

/// `.app` and `.app.src` files, which hold one term instead of forms.
fn is_app_file(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with(".app") || path.ends_with(".app.src")
}

struct Scope {
    id: String,
    /// Qualified name followed by `::`, or empty for the file.
    prefix: String,
}

/// Properties that only some symbols have.
#[derive(Default)]
struct Extra {
    docstring: Option<String>,
    signature: Option<String>,
    exported: Option<bool>,
}

/// The latest function, which further clauses of the same name extend.
struct Function<'a> {
    name: &'a str,
    index: usize,
    scope: Scope,
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    export_all: bool,
    exports: HashSet<&'a str>,
    /// Macros defined as `?MODULE`.
    self_macros: HashSet<&'a str>,
    /// Macros defined as an atom.
    atom_macros: HashMap<&'a str, &'a str>,
    function: Option<Function<'a>>,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn atom(&self, node: Node<'_>) -> &'a str {
        unquote(self.text(node))
    }

    fn atom_field(&self, node: Node<'_>, name: &'static str) -> Option<&'a str> {
        field(node, name).map(|n| self.atom(n))
    }

    /// Name of the macro a node uses, if it is a macro use.
    fn macro_name(&self, node: Node<'_>) -> Option<&'a str> {
        (node.kind() == "macro_call_expr")
            .then(|| field(node, "name").map(|n| self.text(n)))
            .flatten()
    }

    /// UTF-16 column of a byte offset, given its column in bytes.
    fn column(&self, offset: usize, bytes: usize) -> usize {
        if self.ascii {
            return bytes;
        }
        self.source
            .get(offset.saturating_sub(bytes)..offset)
            .map_or(bytes, |text| text.encode_utf16().count())
    }

    fn start_column(&self, node: Node<'_>) -> usize {
        self.column(node.start_byte(), node.start_position().column)
    }

    fn reference(&mut self, from: &str, name: &str, kind: &str, at: Node<'_>) {
        self.refs.push(json!({
            "fromNodeId": from, "referenceName": name,
            "referenceKind": kind, "line": at.start_position().row + 1,
            "column": self.start_column(at),
        }));
    }

    /// Add a symbol to a scope and return the scope it opens. A symbol without
    /// a name is dropped.
    fn declare(
        &mut self,
        scope: &Scope,
        kind: &str,
        name: &str,
        node: Node<'_>,
        extra: Extra,
    ) -> Option<Scope> {
        if name.is_empty() {
            return None;
        }
        let (start, end) = (node.start_position(), node.end_position());
        let line = start.row + 1;
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{line}", self.path));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{kind}:{hex}");
        let qualified = format!("{}{name}", scope.prefix);
        self.edges
            .push(json!({"source": scope.id, "target": id, "kind": "contains"}));
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "erlang", "updatedAt": self.now,
            "startLine": line, "endLine": end.row + 1,
            "startColumn": self.start_column(node),
            "endColumn": self.column(node.end_byte(), end.column),
        });
        if let Some(docstring) = extra.docstring {
            value["docstring"] = docstring.into();
        }
        if let Some(signature) = extra.signature {
            value["signature"] = signature.into();
        }
        if let Some(exported) = extra.exported {
            value["isExported"] = exported.into();
        }
        self.nodes.push(value);
        Some(Scope {
            id,
            prefix: format!("{qualified}::"),
        })
    }

    /// Whole text of a node as a signature.
    fn signature(&self, node: Node<'_>, limit: usize) -> Extra {
        Extra {
            signature: Some(collapse(self.text(node), limit)),
            ..Extra::default()
        }
    }

    /// Cleaned text of the comments directly before a node. That includes a
    /// comment trailing the previous form on its own line.
    fn docstring(&self, node: Node<'_>) -> Option<String> {
        let mut comments = Vec::new();
        let mut sibling = node.prev_named_sibling();
        while let Some(comment) = sibling.filter(|s| s.kind() == "comment") {
            comments.push(clean_comment(self.text(comment)));
            sibling = comment.prev_named_sibling();
        }
        comments.reverse();
        (!comments.is_empty()).then(|| trim(&comments.join("\n")).to_string())
    }

    /// Collect the exports and macros that calls and functions look up. They
    /// apply wherever in the file they stand.
    fn survey(&mut self, root: Node<'_>) {
        for form in named(root) {
            match form.kind() {
                "compile_options_attribute" => {
                    self.export_all |= self.text(form).contains("export_all");
                }
                "export_attribute" => {
                    for entry in named(form) {
                        if entry.kind() == "fa" {
                            self.exports.extend(self.atom_field(entry, "fun"));
                        }
                    }
                }
                "pp_define" => {
                    let name = field(form, "lhs").and_then(|lhs| field(lhs, "name"));
                    let (Some(name), Some(value)) = (name, field(form, "replacement")) else {
                        continue;
                    };
                    let name = self.text(name);
                    if self.macro_name(value) == Some("MODULE") {
                        self.self_macros.insert(name);
                    } else if value.kind() == "atom" {
                        self.atom_macros.insert(name, self.atom(value));
                    }
                }
                _ => {}
            }
        }
    }

    /// Extract one top-level form, or one term of a file without forms.
    fn form(&mut self, scope: &Scope, node: Node<'_>) {
        match node.kind() {
            "fun_decl" => self.clause(scope, node),
            "record_decl" => self.record(scope, node),
            "type_alias" | "opaque" => {
                let name = field(node, "name").and_then(|n| self.atom_field(n, "name"));
                if let Some(name) = name {
                    let extra = self.signature(node, SHORT_SIGNATURE);
                    self.declare(scope, "type_alias", name, node, extra);
                }
            }
            "pp_define" => self.define(scope, node),
            "behaviour_attribute" => {
                if let Some(name) = self.atom_field(node, "name") {
                    self.reference(&scope.id, name, "implements", node);
                }
            }
            "spec" | "callback" => {}
            "import_attribute" | "pp_include" | "pp_include_lib" => {
                self.import(scope, node);
                // Macros in an import are uses like any other.
                self.uses(&scope.id, node);
            }
            "tuple" if is_app_file(self.path) => {
                let terms = named(node);
                match terms.first() {
                    Some(tag) if tag.kind() == "atom" && self.atom(*tag) == "application" => {
                        if let Some(list) = terms.get(2).filter(|t| t.kind() == "list") {
                            self.application(scope, *list);
                        }
                    }
                    _ => self.uses(&scope.id, node),
                }
            }
            // The reference has no case for `-nominal`, so its types count as
            // calls.
            _ => self.uses(&scope.id, node),
        }
    }

    /// Declare a function, or extend the latest one if the name repeats. That
    /// also groups adjacent functions that differ in arity only.
    fn clause(&mut self, scope: &Scope, node: Node<'_>) {
        // A clause made by a macro alone has no name.
        let clause = named(node)
            .into_iter()
            .find(|c| c.kind() == "function_clause");
        let Some(clause) = clause else { return };
        let Some(name) = self.atom_field(clause, "name").filter(|n| !n.is_empty()) else {
            return;
        };
        let function = match self.function.take().filter(|f| f.name == name) {
            Some(function) => {
                let end = node.end_position().row as u64 + 1;
                let last = &mut self.nodes[function.index]["endLine"];
                if last.as_u64() < Some(end) {
                    *last = end.into();
                }
                function
            }
            None => {
                let spec = self.spec(node, name);
                let signature = match spec {
                    Some(spec) => collapse(self.text(spec), LONG_SIGNATURE),
                    None => {
                        let end =
                            field(clause, "body").map_or(clause.end_byte(), |b| b.start_byte());
                        let header = self.source.get(clause.start_byte()..end);
                        collapse(header.unwrap_or(""), usize::MAX)
                    }
                };
                let extra = Extra {
                    docstring: self.docstring(spec.unwrap_or(node)),
                    signature: Some(signature),
                    exported: Some(self.export_all || self.exports.contains(name)),
                };
                let index = self.nodes.len();
                let Some(scope) = self.declare(scope, "function", name, node, extra) else {
                    return;
                };
                Function { name, index, scope }
            }
        };
        // Patterns and guards hold uses too, so walk more than the body.
        self.uses(&function.scope.id, clause);
        self.function = Some(function);
    }

    /// The `-spec` before a function, if it names that function.
    fn spec<'t>(&self, node: Node<'t>, name: &str) -> Option<Node<'t>> {
        let mut previous = node.prev_named_sibling();
        while let Some(comment) = previous.filter(|p| p.kind() == "comment") {
            previous = comment.prev_named_sibling();
        }
        previous.filter(|p| p.kind() == "spec" && self.atom_field(*p, "fun") == Some(name))
    }

    /// Declare a record and its fields. Field types and defaults are skipped.
    fn record(&mut self, scope: &Scope, node: Node<'_>) {
        let Some(name) = self.atom_field(node, "name") else {
            return;
        };
        let extra = Extra {
            docstring: self.docstring(node),
            ..self.signature(node, LONG_SIGNATURE)
        };
        let Some(record) = self.declare(scope, "struct", name, node, extra) else {
            return;
        };
        for member in named(node) {
            if member.kind() == "record_field" {
                if let Some(name) = self.atom_field(member, "name") {
                    self.declare(&record, "field", name, member, Extra::default());
                }
            }
        }
    }

    /// Declare a macro. What its replacement calls belongs to the macro, and
    /// each use of the macro refers to it.
    fn define(&mut self, scope: &Scope, node: Node<'_>) {
        let Some(name) = field(node, "lhs").and_then(|lhs| field(lhs, "name")) else {
            return;
        };
        let extra = self.signature(node, SHORT_SIGNATURE);
        let constant = self.declare(scope, "constant", self.text(name), node, extra);
        if let (Some(constant), Some(value)) = (constant, field(node, "replacement")) {
            self.uses(&constant.id, value);
        }
    }

    /// Declare an import and reference the module or header it names.
    fn import(&mut self, scope: &Scope, node: Node<'_>) {
        let (name, extra) = if node.kind() == "import_attribute" {
            let extra = self.signature(node, SHORT_SIGNATURE);
            (self.atom_field(node, "module"), extra)
        } else {
            let header = field(node, "file").map(|file| {
                let text = self.text(file);
                let text = text.strip_prefix('"').unwrap_or(text);
                text.strip_suffix('"').unwrap_or(text)
            });
            let extra = Extra {
                signature: Some(trim(self.text(node)).to_string()),
                ..Extra::default()
            };
            (header, extra)
        };
        let Some(name) = name else { return };
        if self.declare(scope, "import", name, node, extra).is_some() {
            self.reference(&scope.id, name, "imports", node);
        }
    }

    /// Reference the callback module and dependencies in the property list of
    /// an application resource.
    fn application(&mut self, scope: &Scope, properties: Node<'_>) {
        for property in named(properties) {
            let parts = named(property);
            let (true, [key, value, ..]) = (property.kind() == "tuple", &parts[..]) else {
                continue;
            };
            if key.kind() != "atom" {
                continue;
            }
            let values = named(*value);
            let (names, kind) = match (self.atom(*key), value.kind()) {
                ("mod", "tuple") => (&values[..values.len().min(1)], "references"),
                ("applications" | "included_applications", "list") => (&values[..], "imports"),
                _ => continue,
            };
            for name in names {
                if name.kind() == "atom" && !self.atom(*name).is_empty() {
                    self.reference(&scope.id, self.atom(*name), kind, *name);
                }
            }
        }
    }

    /// Reference every call, function value, macro and record under a node.
    /// Preorder with an explicit stack, so nesting cannot overflow ours.
    fn uses(&mut self, from: &str, node: Node<'_>) {
        // Each node goes with its parent if that is a `module:function` pair.
        let mut stack = vec![(node, None)];
        while let Some((node, remote)) = stack.pop() {
            match node.kind() {
                "call" => self.call(from, node, remote),
                "internal_fun" => {
                    let function = field(node, "fun").filter(|f| f.kind() == "atom");
                    if let Some(function) = function {
                        self.reference(from, self.atom(function), "references", node);
                    }
                }
                "external_fun" => {
                    let module = field(node, "module").and_then(|m| field(m, "name"));
                    if let (Some(module), Some(function)) = (module, field(node, "fun")) {
                        if module.kind() == "atom" && function.kind() == "atom" {
                            let name = format!("{}::{}", self.atom(module), self.atom(function));
                            self.reference(from, &name, "references", node);
                        }
                    }
                }
                "macro_call_expr" => {
                    if let Some(name) = self.macro_name(node).filter(|n| !is_predefined(n)) {
                        // Arguments make the use part of the call chain.
                        let kind = match field(node, "args") {
                            Some(_) => "calls",
                            None => "references",
                        };
                        self.reference(from, name, kind, node);
                    }
                }
                "record_expr" | "record_update_expr" | "record_index_expr"
                | "record_field_expr" => {
                    let name = field(node, "name")
                        .filter(|n| n.kind() == "record_name")
                        .and_then(|n| field(n, "name"))
                        .filter(|n| n.kind() == "atom");
                    if let Some(name) = name {
                        self.reference(from, self.atom(name), "references", node);
                    }
                }
                _ => {}
            }
            let parent = (node.kind() == "remote").then_some(node);
            stack.extend(named(node).into_iter().rev().map(|child| (child, parent)));
        }
    }

    /// Reference what a call names, as `module::function` or `function`, and
    /// what it is known to reach. Computed names give nothing.
    fn call(&mut self, from: &str, node: Node<'_>, remote: Option<Node<'_>>) {
        let mut callee = field(node, "expr");
        // The grammar puts the call in the pair. Its node types also allow the
        // pair in the call.
        let remote = remote.or_else(|| {
            let pair = callee.filter(|c| c.kind() == "remote")?;
            callee = field(pair, "fun");
            Some(pair)
        });
        let Some(callee) = callee.filter(|c| c.kind() == "atom") else {
            return;
        };
        let function = self.atom(callee);
        let module = remote
            .and_then(|pair| field(pair, "module"))
            .and_then(|wrapper| field(wrapper, "module"));
        let module = match module {
            Some(module) if module.kind() == "atom" => Some(self.atom(module)),
            // `?MODULE:f()` is a local call.
            Some(module) if self.macro_name(module) != Some("MODULE") => return,
            _ => None,
        };
        match module {
            Some(module) => self.reference(from, &format!("{module}::{function}"), "calls", node),
            None => self.reference(from, function, "calls", node),
        }

        let arguments = field(node, "args").map(named).unwrap_or_default();
        if module == Some("gen_server") && matches!(function, "call" | "cast" | "send_request") {
            let server = arguments.first().and_then(|target| self.server(*target));
            if let Some(server) = server {
                let handler = match function {
                    "cast" => "handle_cast",
                    _ => "handle_call",
                };
                self.reference(from, &format!("{server}::{handler}"), "calls", node);
            }
        }
        if takes_mfa(module, function) {
            // The first static module and function pair, since the arguments
            // before it depend on the arity.
            for pair in arguments.windows(2) {
                let (module, target) = (pair[0], pair[1]);
                if target.kind() != "atom" {
                    continue;
                }
                let name = self.atom(target);
                let name = if module.kind() == "atom" {
                    format!("{}::{name}", self.atom(module))
                } else if self.macro_name(module) == Some("MODULE") {
                    name.to_string()
                } else {
                    continue;
                };
                self.reference(from, &name, "calls", target);
                break;
            }
        }
    }

    /// Module of the server a request goes to. Servers are registered under
    /// their module name by convention.
    fn server(&self, target: Node<'_>) -> Option<&'a str> {
        let own = || {
            let name = self.path.rsplit('/').next().unwrap_or(self.path);
            name.strip_suffix(".erl").unwrap_or(name)
        };
        let module = if target.kind() == "atom" {
            self.atom(target)
        } else {
            match self.macro_name(target)? {
                "MODULE" => own(),
                name if self.self_macros.contains(name) => own(),
                name => self.atom_macros.get(name).copied()?,
            }
        };
        (!module.is_empty()).then_some(module)
    }
}

/// Extract a file whose tree `root` was parsed from exactly `source`.
pub fn extract(path: &str, source: &str, root: Node<'_>) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "erlang", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source,
        ascii: source.is_ascii(),
        now,
        export_all: false,
        exports: HashSet::new(),
        self_macros: HashSet::new(),
        atom_macros: HashMap::new(),
        function: None,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
    };
    extractor.survey(root);
    let forms = named(root);
    let mut scope = Scope {
        id: file_id,
        prefix: String::new(),
    };
    // The first `-module` scopes the whole file, even forms before it.
    let module = forms.iter().find(|f| f.kind() == "module_attribute");
    if let Some(module) = module {
        let name = extractor.atom_field(*module, "name").unwrap_or("");
        if let Some(inner) = extractor.declare(&scope, "namespace", name, *module, Extra::default())
        {
            scope = inner;
        }
    }
    for form in forms {
        extractor.form(&scope, form);
    }

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

// Expected values, IDs included, were checked against the TypeScript extractor.
// Parsing goes through `crate::extract`, which owns the grammar.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut result = crate::extract(path, "erlang", source).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert, in order, `kind qualified-name line column end-line` for each
    /// symbol and `owner kind name line column` for each reference.
    /// Containment must agree with the qualified name.
    fn check(path: &str, source: &str, symbols: &[&str], references: &[&str]) {
        let result = run(path, source);
        let nodes = result["nodes"].as_array().unwrap();
        let owner = |id: &Value| {
            let node = nodes.iter().find(|n| &n["id"] == id).unwrap();
            match node["kind"].as_str().unwrap() {
                "file" => "file",
                _ => node["qualifiedName"].as_str().unwrap(),
            }
        };
        let edges = result["edges"].as_array().unwrap();
        assert_eq!(edges.len() + 1, nodes.len(), "{source}");
        let found: Vec<_> = nodes[1..]
            .iter()
            .zip(edges)
            .map(|(n, e)| {
                assert_eq!(n["id"], e["target"]);
                assert_eq!(e["kind"], "contains");
                let (kind, name) = (n["kind"].as_str().unwrap(), n["name"].as_str().unwrap());
                let qualified = n["qualifiedName"].as_str().unwrap();
                match owner(&e["source"]) {
                    "file" => assert_eq!(qualified, name),
                    parent => assert_eq!(qualified, format!("{parent}::{name}")),
                }
                let (line, column, end) = (&n["startLine"], &n["startColumn"], &n["endLine"]);
                format!("{kind} {qualified} {line} {column} {end}")
            })
            .collect();
        assert_eq!(found, symbols, "{source}");
        let found: Vec<_> = result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                format!(
                    "{} {} {} {} {}",
                    owner(&r["fromNodeId"]),
                    r["referenceKind"].as_str().unwrap(),
                    r["referenceName"].as_str().unwrap(),
                    r["line"],
                    r["column"]
                )
            })
            .collect();
        assert_eq!(found, references, "{source}");
    }

    /// Assert one property of every symbol but the file, with `-` for none.
    fn property(source: &str, key: &str, expected: &[&str]) {
        let result = run("m.erl", source);
        let found: Vec<_> = result["nodes"].as_array().unwrap()[1..]
            .iter()
            .map(|n| match &n[key] {
                Value::Null => "-".to_string(),
                Value::Text(text) => text.as_str().to_owned(),
                other => other.to_string(),
            })
            .collect();
        assert_eq!(found, expected, "{key} of {source}");
    }

    #[test]
    fn exact_shape_ids_and_utf16_columns() {
        let file = "file:s/m.erl";
        let module = "namespace:49c9bf3a364cfac880288b3685c4c127";
        let function = "function:19362dfde9dfa80d32638eadd18670fe";
        assert_eq!(
            run(
                "s/m.erl",
                "-module(m). % \u{1F600}\r\n%%  \u{E9} doc\r\nf() -> g(\"\u{1F600}\"), h().\r\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "m.erl", "qualifiedName": "s/m.erl",
                    "filePath": "s/m.erl", "language": "erlang", "isExported": false,
                    "startLine": 1, "endLine": 4, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": module, "kind": "namespace", "name": "m", "qualifiedName": "m",
                    "filePath": "s/m.erl", "language": "erlang",
                    "startLine": 1, "endLine": 1, "startColumn": 0, "endColumn": 11,
                }, {
                    "id": function, "kind": "function", "name": "f", "qualifiedName": "m::f",
                    "filePath": "s/m.erl", "language": "erlang",
                    "startLine": 3, "endLine": 3, "startColumn": 0, "endColumn": 20,
                    "docstring": "\u{1F600}\n\u{E9} doc", "signature": "f()", "isExported": false,
                }],
                "edges": [
                    {"source": file, "target": module, "kind": "contains"},
                    {"source": module, "target": function, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": function, "referenceName": "g",
                    "referenceKind": "calls", "line": 3, "column": 7,
                }, {
                    "fromNodeId": function, "referenceName": "h",
                    "referenceKind": "calls", "line": 3, "column": 16,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn attributes_declare_symbols_without_type_calls() {
        let source = r#"-module('my mod').
-behaviour(gen_server).
-behavior('b x').
-include("a.hrl").
-include_lib("k/include/l.hrl").
-include(?HRL).
-include("").
-import('lists', [map/2,
   nth/2]).
-import(?LIB, [f/1]).
-type t() :: atom() | foo(integer()).
-opaque 'o p'(A) :: {A,   pid()}.
-nominal n() :: pid().
-callback cb(term()) -> ok.
-custom(f(1)).
-record(r, {a = f(1) :: pid(), 'b c', d}).
-record(empty, {})."#;
        check(
            "m.erl",
            source,
            &[
                "namespace my mod 1 0 1",
                "import my mod::a.hrl 4 0 4",
                "import my mod::k/include/l.hrl 5 0 5",
                "import my mod::?HRL 6 0 6",
                "import my mod::lists 8 0 9",
                "import my mod::?LIB 10 0 10",
                "type_alias my mod::t 11 0 11",
                "type_alias my mod::o p 12 0 12",
                "struct my mod::r 16 0 16",
                "field my mod::r::a 16 12 16",
                "field my mod::r::b c 16 31 16",
                "field my mod::r::d 16 38 16",
                "struct my mod::empty 17 0 17",
            ],
            &[
                "my mod implements gen_server 2 0",
                "my mod implements b x 3 0",
                "my mod imports a.hrl 4 0",
                "my mod imports k/include/l.hrl 5 0",
                "my mod imports ?HRL 6 0",
                "my mod references HRL 6 9",
                "my mod imports lists 8 0",
                "my mod imports ?LIB 10 0",
                "my mod references LIB 10 8",
                "my mod calls pid 13 16",
                "my mod calls f 15 8",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "-include(\"a.hrl\").",
                "-include_lib(\"k/include/l.hrl\").",
                "-include(?HRL).",
                "-import('lists', [map/2, nth/2]).",
                "-import(?LIB, [f/1]).",
                "-type t() :: atom() | foo(integer()).",
                "-opaque 'o p'(A) :: {A, pid()}.",
                "-record(r, {a = f(1) :: pid(), 'b c', d}).",
                "-",
                "-",
                "-",
                "-record(empty, {}).",
            ],
        );
    }

    #[test]
    fn clauses_merge_and_use_their_spec() {
        let source = r#"-module(m).
-export([a/1, c/0]).
%% Doc a.
%%% * more
-spec a(integer()) ->
    ok.
% between
a(1) -> x();
a(#r{id = I}) when is_atom(I) -> y().
-type t() :: any().
a(_, _) -> z().
b(X)
   when X > 0 -> ok. % trailing
c() -> ok.
-spec other() -> ok.
'd'() -> ok.
?NAME(X) -> w(X).
a() -> v()."#;
        check(
            "m.erl",
            source,
            &[
                "namespace m 1 0 1",
                "function m::a 8 0 11",
                "type_alias m::t 10 0 10",
                "function m::b 12 0 13",
                "function m::c 14 0 14",
                "function m::d 16 0 16",
                "function m::?NAME 17 0 17",
                "function m::a 18 0 18",
            ],
            &[
                "m::a calls x 8 8",
                "m::a references r 9 2",
                "m::a calls is_atom 9 19",
                "m::a calls y 9 33",
                "m::a calls z 11 11",
                "m::?NAME references NAME 17 0",
                "m::?NAME calls w 17 12",
                "m::a calls v 18 7",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "-spec a(integer()) -> ok.",
                "-type t() :: any().",
                "b(X) when X > 0",
                "c()",
                "'d'()",
                "?NAME(X)",
                "a()",
            ],
        );
        property(
            source,
            "docstring",
            &["-", "Doc a.\nmore", "-", "-", "trailing", "-", "-", "-"],
        );
        property(
            source,
            "isExported",
            &["-", "true", "-", "false", "true", "false", "false", "true"],
        );
    }

    #[test]
    fn export_all_exports_every_function() {
        let source = "f() -> ok.\n-compile([export_all, nowarn_export_all]).";
        check("m.erl", source, &["function f 1 0 1"], &[]);
        property(source, "isExported", &["true"]);
    }

    #[test]
    fn uses_name_static_targets_only() {
        check(
            "m.erl",
            r#"-module(m).
f(M, X) ->
 g(1), 'q g'(2), lists:map(X, h(3)), 'a b':'c d'(1),
 ?MODULE:loc(), M:dyn(k()), X(1), ?M:no(), ?M(n(1)), (p)(1),
 m:q(1)(2), fun g/1, fun l:g/2, fun M:g/1, fun ?MODULE:g/1, fun M/1,
 #r{a = s()}, X#r{a = 1}, #r.a, X#r.a, #?REC{a = 1}, X#mod:r.a,
 ?T, ?'q t', ??T, ?LOG(u(1)), ?LINE, ?FUNCTION_NAME,
 case v() of 1 when is_atom(X) -> 1 end,
 [w(I) || I <- y()], fun(A) -> z(A) end, "s" ?S "t"."#,
            &["namespace m 1 0 1", "function m::f 2 0 9"],
            &[
                "m::f calls g 3 1",
                "m::f calls q g 3 7",
                "m::f calls lists::map 3 23",
                "m::f calls h 3 30",
                "m::f calls a b::c d 3 43",
                "m::f calls loc 4 9",
                "m::f calls k 4 22",
                "m::f references M 4 34",
                "m::f calls M 4 43",
                "m::f calls n 4 46",
                "m::f calls q 5 3",
                "m::f references g 5 12",
                "m::f references l::g 5 21",
                "m::f references r 6 1",
                "m::f calls s 6 8",
                "m::f references r 6 14",
                "m::f references r 6 26",
                "m::f references r 6 32",
                "m::f references REC 6 40",
                "m::f references T 7 1",
                "m::f references 'q t' 7 5",
                "m::f calls LOG 7 18",
                "m::f calls u 7 23",
                "m::f calls v 8 6",
                "m::f calls is_atom 8 20",
                "m::f calls w 9 2",
                "m::f calls y 9 15",
                "m::f calls z 9 31",
                "m::f references S 9 45",
            ],
        );
    }

    #[test]
    fn server_requests_reach_the_handlers_of_static_targets() {
        check(
            "src/srv.erl",
            r#"-define(SELF, ?MODULE).
-define(STORE, 'kv store').
-define(STORE, kv2).
-define(NUM, 1).
f(P) ->
 gen_server:call(?MODULE, a), gen_server:cast(?SELF, a), gen_server:send_request(?STORE, a),
 gen_server:call('x y', a), gen_server:call(?NUM, a), gen_server:call(P, a), gen_server:call({a, b}, a),
 gen_server:reply(a, b), gen_server:call(), gen_server:call('', a)."#,
            &[
                "constant SELF 1 0 1",
                "constant STORE 2 0 2",
                "constant STORE 3 0 3",
                "constant NUM 4 0 4",
                "function f 5 0 8",
            ],
            &[
                "f calls gen_server::call 6 12",
                "f calls srv::handle_call 6 12",
                "f calls gen_server::cast 6 41",
                "f calls srv::handle_cast 6 41",
                "f references SELF 6 46",
                "f calls gen_server::send_request 6 68",
                "f calls kv2::handle_call 6 68",
                "f references STORE 6 81",
                "f calls gen_server::call 7 12",
                "f calls x y::handle_call 7 12",
                "f calls gen_server::call 7 39",
                "f references NUM 7 44",
                "f calls gen_server::call 7 65",
                "f calls gen_server::call 7 88",
                "f calls gen_server::reply 8 12",
                "f calls gen_server::call 8 36",
                "f calls gen_server::call 8 55",
            ],
        );
    }

    #[test]
    fn spawn_and_apply_reach_the_function_they_name() {
        check(
            "m.erl",
            r#"f(M, N) ->
 spawn(?MODULE, a, []), spawn(N, o, b, []), erlang:apply(o, 'c d', []),
 timer:apply_after(5, o, d, []), rpc:call(N, ?MODULE, e, []),
 spawn(M, f, []), spawn(fun() -> h() end), other:spawn(o, x, []),
 ?MODULE:spawn(o, i, []), proc_lib:start_link(o, % why
  j, []), apply(node, o, k, [])."#,
            &["function f 1 0 6"],
            &[
                "f calls spawn 2 1",
                "f calls a 2 16",
                "f calls spawn 2 24",
                "f calls o::b 2 36",
                "f calls erlang::apply 2 51",
                "f calls o::c d 2 60",
                "f calls timer::apply_after 3 7",
                "f calls o::d 3 25",
                "f calls rpc::call 3 37",
                "f calls e 3 54",
                "f calls spawn 4 1",
                "f calls spawn 4 18",
                "f calls h 4 33",
                "f calls other::spawn 4 49",
                "f calls spawn 5 9",
                "f calls o::i 5 18",
                "f calls proc_lib::start_link 5 35",
                "f calls apply 6 10",
                "f calls node::o 6 22",
            ],
        );
    }

    #[test]
    fn macros_own_what_their_replacement_uses() {
        check(
            "m.hrl",
            r#"-define(TIMEOUT, 5000).
-define(LOG(E), audit:log(E, ?TIMEOUT)).
-define(EMPTY, ).
-define('q m', g()).
-define(cl, f(X) -> h(X)).
-define(G, a(X), b(X)).
-if(f(?OTP_RELEASE)).
-ifdef(TIMEOUT).
-elif(?X).
-endif."#,
            &[
                "constant TIMEOUT 1 0 1",
                "constant LOG 2 0 2",
                "constant EMPTY 3 0 3",
                "constant 'q m' 4 0 4",
                "constant cl 5 0 5",
                "constant G 6 0 6",
            ],
            &[
                "LOG calls audit::log 2 22",
                "LOG references TIMEOUT 2 29",
                "'q m' calls g 4 15",
                "cl calls h 5 20",
                "G calls a 6 11",
                "G calls b 6 17",
                "file calls f 7 4",
                "file references X 9 6",
            ],
        );
    }

    #[test]
    fn application_resources_name_modules_and_dependencies() {
        let source = r#"% c
{application, 'my app', [
  {description, "d"},
  {mod, {my_app, [f()]}},
  {applications, [kernel, 'std lib', "x", '']},
  {included_applications, [inc]},
  {'mod', {b, []}, extra},
  {mod, x}, {applications}, {env, [{mod, {no, []}}]}, {optional_applications, [o]}
]}."#;
        let expected = [
            "file references my_app 4 9",
            "file imports kernel 5 18",
            "file imports std lib 5 26",
            "file imports inc 6 27",
            "file references b 7 11",
        ];
        check("a.app.src", source, &[], &expected);
        check("a.APP", source, &[], &expected);
        check("a.erl", source, &[], &["file calls f 4 18"]);
        check(
            "b.app",
            "{application, x, f()}.\n{other, f()}.",
            &[],
            &["file calls f 2 8"],
        );
    }

    #[test]
    fn escripts_skip_the_shebang() {
        let source = "#!/usr/bin/env escript\n%% Main.\nmain(_) -> gen_server:call(?MODULE, a).";
        check(
            "bin/tool.escript",
            source,
            &["function main 3 0 3"],
            &[
                "main calls gen_server::call 3 22",
                "main calls tool.escript::handle_call 3 22",
            ],
        );
        property(source, "docstring", &["Main."]);
    }

    #[test]
    fn signatures_are_cut_in_utf16_units() {
        assert_eq!(collapse(" a   b ", 2), "a ");
        assert_eq!(collapse("a \u{1f600}", 3), "a \u{fffd}");
        let long = "\u{1F600}".repeat(200);
        let source = format!("-spec f(' {long}') -> ok.\nf(_) -> ok.\n-type t() :: '{long}'.");
        let spec = format!("-spec f(' {}", "\u{1F600}".repeat(145));
        let alias = format!("-type t() :: '{}", "\u{1F600}".repeat(93));
        property(&source, "signature", &[&spec, &alias]);
    }

    #[test]
    fn empty_files_keep_a_file_node_and_malformed_files_defer() {
        check("m.erl", "", &[], &[]);
        let error = crate::extract("m.erl", "erlang", "-module(m).\nf(");
        assert!(error.unwrap_err().starts_with("defer:"));
    }
}
