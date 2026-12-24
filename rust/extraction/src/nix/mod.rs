// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/nix.ts, together with the parts of
//! SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns and the
//! 100 unit signature limit count UTF-16 code units. A limit that splits a
//! surrogate pair leaves U+FFFD, since a Rust string cannot hold half of one.
//!
//! Only functions open a scope. Attribute sets do not, so their members belong
//! to the enclosing function or to the file.

use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Longest quoted source text in a signature, in UTF-16 code units.
const SIGNATURE_LIMIT: usize = 100;

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn last_named(node: Node<'_>) -> Option<Node<'_>> {
    node.named_child(node.named_child_count().checked_sub(1)?)
}

/// The named field, or the named child at `at` when the field is absent.
fn field<'t>(node: Node<'t>, name: &str, at: usize) -> Option<Node<'t>> {
    node.child_by_field_name(name)
        .or_else(|| node.named_child(at))
}

fn function(apply: Node<'_>) -> Option<Node<'_>> {
    field(apply, "function", 0)
}

fn unwrap_variable(node: Node<'_>) -> Node<'_> {
    match node.kind() {
        "variable_expression" => node.named_child(0).unwrap_or(node),
        _ => node,
    }
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// The first `SIGNATURE_LIMIT` units, and whether the text reached the limit.
fn clip(text: &str) -> (String, bool) {
    let units: Vec<u16> = text.encode_utf16().take(SIGNATURE_LIMIT).collect();
    let full = units.len() == SIGNATURE_LIMIT;
    (String::from_utf16_lossy(&units), full)
}

/// A relative path without interpolation or other syntax.
fn is_static_path(path: &str) -> bool {
    (path.starts_with("./") || path.starts_with("../"))
        && !path.contains(|c: char| is_space(c) || "{}()[];\"'<>$".contains(c))
}

/// `callPackage ./pkg.nix { }` loads a file the way `import` does.
fn is_call_package(name: &str) -> bool {
    matches!(
        name.rsplit('.').next(),
        Some("callPackage" | "callPackages")
    )
}

fn function_signature(params: &[&str]) -> String {
    match params {
        [] => "()".into(),
        [one] if one.starts_with('(') || one.contains(['{', '@']) => one.to_string(),
        [one] => format!("({one})"),
        many => many.join(" : "),
    }
}

/// First argument of a curried call: `f a b` gives `a`.
fn first_argument(mut apply: Node<'_>) -> Option<Node<'_>> {
    while let Some(inner) = function(apply).filter(|f| f.kind() == "apply_expression") {
        apply = inner;
    }
    field(apply, "argument", 1)
}

/// A node waiting to be visited, with what its ancestors determine.
#[derive(Clone, Copy)]
struct Step<'t> {
    node: Node<'t>,
    /// Index of the enclosing scope.
    scope: usize,
    /// An ancestor is an attribute set.
    in_attrset: bool,
    /// An ancestor is a binding, or a `let` that holds this node outside its
    /// body. Either keeps members private.
    hidden: bool,
    /// The parent is a call and this node is the function it applies.
    callee: bool,
}

impl<'t> Step<'t> {
    /// Step to a node directly below this one.
    fn child(self, node: Node<'t>) -> Self {
        let parent = self.node;
        let mut step = Self {
            node,
            callee: false,
            ..self
        };
        match parent.kind() {
            "binding" => step.hidden = true,
            "attrset_expression" | "rec_attrset_expression" => step.in_attrset = true,
            "let_expression" => step.hidden |= parent.child_by_field_name("body") != Some(node),
            "apply_expression" => step.callee = function(parent) == Some(node),
            _ => {}
        }
        step
    }

    /// The node is a member of the attribute set the file evaluates to.
    fn exported(self) -> bool {
        self.in_attrset && !self.hidden
    }
}

struct Scope {
    id: String,
    /// Qualified name followed by `::`, or empty for the file.
    prefix: String,
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    scopes: Vec<Scope>,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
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

    fn reference(&mut self, scope: usize, name: &str, kind: &str, at: Node<'_>) {
        self.refs.push(json!({
            "fromNodeId": self.scopes[scope].id, "referenceName": name,
            "referenceKind": kind, "line": at.start_position().row + 1,
            "column": self.start_column(at),
        }));
    }

    /// Add a symbol to a scope and return its ID and qualified name.
    fn declare(
        &mut self,
        scope: usize,
        kind: &str,
        name: &str,
        node: Node<'_>,
        signature: Option<String>,
        exported: Option<bool>,
    ) -> (String, String) {
        let (start, end) = (node.start_position(), node.end_position());
        let line = start.row + 1;
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{line}", self.path));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{kind}:{hex}");
        let parent = &self.scopes[scope];
        let qualified = format!("{}{name}", parent.prefix);
        self.edges
            .push(json!({"source": parent.id, "target": id, "kind": "contains"}));
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "nix", "updatedAt": self.now,
            "startLine": line, "endLine": end.row + 1,
            "startColumn": self.start_column(node),
            "endColumn": self.column(node.end_byte(), end.column),
        });
        if let Some(signature) = signature {
            value["signature"] = signature.into();
        }
        if let Some(exported) = exported {
            value["isExported"] = exported.into();
        }
        self.nodes.push(value);
        (id, qualified)
    }

    /// Declare an import of a file and reference it.
    fn file_import(&mut self, scope: usize, path: &str, at: Node<'_>) {
        let (signature, _) = clip(trim(self.text(at)));
        self.declare(scope, "import", path, at, Some(signature), None);
        self.reference(scope, path, "imports", at);
    }

    /// Path named by an import argument. Computed paths give `None`.
    fn import_path(&self, mut argument: Node<'_>) -> Option<&'a str> {
        while argument.kind() == "parenthesized_expression" {
            let Some(inner) = argument.named_child(0) else {
                break;
            };
            argument = inner;
        }
        let text = trim(self.text(argument));
        let unquote = |quote: char| text.strip_prefix(quote)?.strip_suffix(quote);
        let path = unquote('"').or_else(|| unquote('\'')).unwrap_or(text);
        Some(path).filter(|path| is_static_path(path))
    }

    /// Parameters and body of a possibly curried function.
    fn curried<'t>(&self, mut lambda: Node<'t>) -> (Vec<&'a str>, Option<Node<'t>>) {
        let mut params = Vec::new();
        while let Some(body) = last_named(lambda) {
            let range = lambda.start_byte()..body.start_byte();
            let part = trim(self.source.get(range).unwrap_or(""));
            let part = part.strip_suffix(':').map_or(part, trim);
            if !part.is_empty() {
                params.push(part);
            }
            if body.kind() != "function_expression" {
                return (params, Some(body));
            }
            lambda = body;
        }
        (params, None)
    }

    /// Declare a binding and return the step into its value. `None` means the
    /// binding is incomplete and only its children matter.
    fn binding<'t>(&mut self, step: Step<'t>) -> Option<Option<Step<'t>>> {
        let (node, scope) = (step.node, step.scope);
        let name = trim(self.text(field(node, "attrpath", 0)?));
        if name.is_empty() {
            return None;
        }
        let value = field(node, "expression", 1)?;
        let exported = Some(step.exported());

        if value.kind() == "function_expression" {
            let (params, body) = self.curried(value);
            let signature = Some(function_signature(&params));
            let (id, qualified) = self.declare(scope, "function", name, node, signature, exported);
            self.scopes.push(Scope {
                id,
                prefix: format!("{qualified}::"),
            });
            let scope = self.scopes.len() - 1;
            return Some(body.map(|body| Step {
                scope,
                ..step.child(body)
            }));
        }

        let (text, full) = clip(self.text(value));
        let dots = if full { "..." } else { "" };
        let signature = (!text.is_empty()).then(|| format!("= {text}{dots}"));
        self.declare(scope, "variable", name, node, signature, exported);

        // NixOS module lists name files without calling `import`. Only literal
        // paths count.
        let last = name.rsplit('.').next();
        if matches!(last, Some("imports" | "modules")) && value.kind() == "list_expression" {
            for entry in named(value) {
                let path = trim(self.text(entry));
                if entry.kind() == "path_expression" && is_static_path(path) {
                    self.file_import(scope, path, entry);
                }
            }
        }
        Some(Some(step.child(value)))
    }

    /// Declare the names an `inherit` brings in. A comment between them counts
    /// as a name, as in the reference.
    fn inherit(&mut self, step: Step<'_>) {
        let attrs = named(step.node)
            .into_iter()
            .find(|c| c.kind() == "inherited_attrs");
        for attr in attrs.map(named).unwrap_or_default() {
            let name = trim(self.text(attr));
            if !name.is_empty() {
                let exported = Some(step.exported());
                self.declare(step.scope, "variable", name, attr, None, exported);
            }
        }
    }

    /// Reference what a call applies. A curried call counts once, at its
    /// outermost level, except that `import ./f.nix { }` is an import inside.
    fn apply(&mut self, step: Step<'_>) {
        let (node, scope) = (step.node, step.scope);
        let direct = function(node).map(|f| trim(self.text(unwrap_variable(f))));
        if matches!(direct, Some("import" | "builtins.import")) {
            if let Some(path) = field(node, "argument", 1).and_then(|a| self.import_path(a)) {
                self.file_import(scope, path, node);
            }
            return;
        }
        if step.callee {
            return;
        }
        let mut callee = node;
        while callee.kind() == "apply_expression" {
            let Some(inner) = function(callee) else {
                break;
            };
            callee = inner;
        }
        let callee = unwrap_variable(callee);
        if !matches!(callee.kind(), "identifier" | "select_expression") {
            return;
        }
        let name = trim(self.text(callee));
        if matches!(name, "" | "import" | "builtins.import") {
            return;
        }
        self.reference(scope, name, "calls", node);
        if is_call_package(name) {
            if let Some(path) = first_argument(node).and_then(|a| self.import_path(a)) {
                self.file_import(scope, path, node);
            }
        }
    }

    /// Preorder walk with an explicit stack, so nesting cannot overflow ours.
    fn walk(&mut self, root: Node<'_>) {
        let mut stack = vec![Step {
            node: root,
            scope: 0,
            in_attrset: false,
            hidden: false,
            callee: false,
        }];
        while let Some(step) = stack.pop() {
            let node = step.node;
            let mut children = named(node);
            match node.kind() {
                "binding" => {
                    if let Some(value) = self.binding(step) {
                        stack.extend(value);
                        continue;
                    }
                }
                // Defaults of formal parameters are not visited.
                "function_expression" => {
                    stack.extend(last_named(node).map(|body| step.child(body)));
                    continue;
                }
                "inherit" | "inherit_from" => {
                    self.inherit(step);
                    children.retain(|c| c.kind() != "inherited_attrs");
                }
                "apply_expression" => self.apply(step),
                _ => {}
            }
            stack.extend(children.into_iter().rev().map(|c| step.child(c)));
        }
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
        "filePath": path, "language": "nix", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source,
        ascii: source.is_ascii(),
        now,
        scopes: vec![Scope {
            id: file_id,
            prefix: String::new(),
        }],
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
    };
    extractor.walk(root);

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

// Expected values, IDs included, were taken from the TypeScript extractor.
// Parsing goes through `crate::extract`, which owns the grammar.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut result = crate::extract(path, "nix", source).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert, in order, `kind qualified-name line column` for each symbol,
    /// with `+` before exported ones, and `owner kind name line column` for
    /// each reference. Containment must agree with the qualified name.
    fn check(source: &str, symbols: &[&str], references: &[&str]) {
        let result = run("a.nix", source);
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
                assert_eq!(n.get("isExported").is_none(), kind == "import");
                let mark = if n["isExported"] == true { "+" } else { "" };
                format!(
                    "{mark}{kind} {qualified} {} {}",
                    n["startLine"], n["startColumn"]
                )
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

    /// Signatures of every symbol, with `-` for none.
    fn signatures(source: &str) -> Vec<String> {
        run("a.nix", source)["nodes"].as_array().unwrap()[1..]
            .iter()
            .map(|n| n["signature"].as_str().unwrap_or("-").to_string())
            .collect()
    }

    #[test]
    fn exact_shape_ids_and_utf16_columns() {
        let file = "file:m/a.nix";
        let f = "function:c801922e3f9950bab8894480be9a885b";
        assert_eq!(
            run(
                "m/a.nix",
                "{\r\n  /* \u{1F600} */ f = x: g \"\u{E9}\" x;\n}\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "a.nix", "qualifiedName": "m/a.nix",
                    "filePath": "m/a.nix", "language": "nix", "isExported": false,
                    "startLine": 1, "endLine": 4, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": f, "kind": "function", "name": "f", "qualifiedName": "f",
                    "filePath": "m/a.nix", "language": "nix", "isExported": true,
                    "startLine": 2, "endLine": 2, "startColumn": 11, "endColumn": 26,
                    "signature": "(x)",
                }],
                "edges": [{"source": file, "target": f, "kind": "contains"}],
                "unresolvedReferences": [{
                    "fromNodeId": f, "referenceName": "g",
                    "referenceKind": "calls", "line": 2, "column": 18,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn functions_open_scopes_and_skip_formal_defaults() {
        let source = r#"let
  v = 10;
  s = arg: arg + 1;
  d = { lib, stdenv }@args: lib.getName stdenv;
  c = a: b: builtins.toString (a + b);
  o = args@{ x ? f 1, ... }: let i = y: h y; in i;
  p = x: # note
    x;
in { e = v; }"#;
        check(
            source,
            &[
                "variable v 2 2",
                "function s 3 2",
                "function d 4 2",
                "function c 5 2",
                "function o 6 2",
                "function o::i 6 33",
                "function p 7 2",
                "+variable e 9 5",
            ],
            &[
                "d calls lib.getName 4 28",
                "c calls builtins.toString 5 12",
                "o::i calls h 6 40",
            ],
        );
        assert_eq!(
            signatures(source),
            [
                "= 10",
                "(arg)",
                "{ lib, stdenv }@args",
                "a : b",
                "args@{ x ? f 1, ... }",
                "(y)",
                "(x: # note)",
                "= v",
            ]
        );
        check(
            "{ a = 1; a = 2; f = x: { g = y: { h = k y; }; }; }",
            &[
                "+variable a 1 2",
                "+variable a 1 9",
                "+function f 1 16",
                "function f::g 1 25",
                "variable f::g::h 1 34",
            ],
            &["f::g calls k 1 38"],
        );
    }

    #[test]
    fn only_members_of_the_returned_set_are_exported() {
        let source = r#"{ lib }:
let l = { q = 1; }; in
{
  e = l;
  k = { name }: mk { inherit name; };
  n = rec { p = true; };
  inherit (lib.x) licenses "two";
  inherit l;
  a.b."c d" = 1;
}"#;
        check(
            source,
            &[
                "variable l 2 4",
                "variable q 2 10",
                "+variable e 4 2",
                "+function k 5 2",
                "variable k::name 5 29",
                "+variable n 6 2",
                "variable p 6 12",
                "+variable licenses 7 18",
                "+variable \"two\" 7 27",
                "+variable l 8 10",
                "+variable a.b.\"c d\" 9 2",
            ],
            &["k calls mk 5 16"],
        );
        assert_eq!(signatures(source)[4], "-");
        check(
            "let r = f { z = 1; }; in f rec { a = let b = 1; in { c = b; }; }",
            &[
                "variable r 1 4",
                "variable z 1 12",
                "+variable a 1 33",
                "variable b 1 41",
                "variable c 1 53",
            ],
            &["file calls f 1 8", "file calls f 1 25"],
        );
        check(
            "f { a = 1; } (x: { b = 2; })",
            &["+variable a 1 4", "+variable b 1 19"],
            &["file calls f 1 0"],
        );
        check(
            "(let a = 1; in { b = a; }).b",
            &["variable a 1 5", "+variable b 1 17"],
            &[],
        );
        check("let { body = 1; }", &["variable body 1 6"], &[]);
    }

    #[test]
    fn inherited_comments_and_expression_positions() {
        check(
            "let inherit /* c */ a b; inherit (f 1) c; in \
             with import ./w.nix {}; assert t 1; a",
            &[
                "variable a 1 20",
                "variable b 1 22",
                "variable c 1 39",
                "import ./w.nix 1 50",
            ],
            &[
                "file calls f 1 34",
                "file imports ./w.nix 1 50",
                "file calls t 1 76",
            ],
        );
    }

    #[test]
    fn imports_need_a_static_project_path() {
        let source = r#"let
 l = import ./x.nix;
 d = builtins.import (./dir) { a = g 1; };
 n = import <nixpkgs> {};
 s = import src.n {};
 q = import "./q.nix";
 o = import ./${v}.nix;
 i = import /abs;
 h = import (./. + "/x");
 p = import ./.;
 w = import (../y.nix) (import ../z.nix);
in l"#;
        check(
            source,
            &[
                "variable l 2 1",
                "import ./x.nix 2 5",
                "variable d 3 1",
                "import ./dir 3 5",
                "variable a 3 31",
                "variable n 4 1",
                "variable s 5 1",
                "variable q 6 1",
                "import ./q.nix 6 5",
                "variable o 7 1",
                "variable i 8 1",
                "variable h 9 1",
                "variable p 10 1",
                "import ./. 10 5",
                "variable w 11 1",
                "import ../y.nix 11 5",
                "import ../z.nix 11 24",
            ],
            &[
                "file imports ./x.nix 2 5",
                "file imports ./dir 3 5",
                "file calls g 3 35",
                "file imports ./q.nix 6 5",
                "file imports ./. 10 5",
                "file imports ../y.nix 11 5",
                "file imports ../z.nix 11 24",
            ],
        );
        assert_eq!(signatures(source)[3], "builtins.import (./dir)");
    }

    #[test]
    fn module_lists_import_literal_paths() {
        check(
            r#"{ config, ... }: {
 imports = [ ./h.nix ../common inputs.m (import ./i.nix) "./s.nix" ./${x}.nix ];
 home.u.imports = [ ./home.nix ];
 flake.modules = [ ./c.nix ];
 other = [ ./no.nix ];
 modules = f [ ./no.nix ];
}"#,
            &[
                "+variable imports 2 1",
                "import ./h.nix 2 13",
                "import ../common 2 21",
                "import ./i.nix 2 41",
                "+variable home.u.imports 3 1",
                "import ./home.nix 3 20",
                "+variable flake.modules 4 1",
                "import ./c.nix 4 19",
                "+variable other 5 1",
                "+variable modules 6 1",
            ],
            &[
                "file imports ./h.nix 2 13",
                "file imports ../common 2 21",
                "file imports ./i.nix 2 41",
                "file imports ./home.nix 3 20",
                "file imports ./c.nix 4 19",
                "file calls f 6 11",
            ],
        );
    }

    #[test]
    fn call_package_imports_its_first_argument() {
        check(
            r#"{
 h = pkgs.callPackage ./hello { };
 t = (callPackages) ../t.nix { } 3;
 d = callPackage p ./no.nix;
 x = a.b.callPackage (./y) (g 1 2);
 z = mycallPackage ./n { };
}"#,
            &[
                "+variable h 2 1",
                "import ./hello 2 5",
                "+variable t 3 1",
                "+variable d 4 1",
                "+variable x 5 1",
                "import ./y 5 5",
                "+variable z 6 1",
            ],
            &[
                "file calls pkgs.callPackage 2 5",
                "file imports ./hello 2 5",
                "file calls callPackage 4 5",
                "file calls a.b.callPackage 5 5",
                "file imports ./y 5 5",
                "file calls g 5 28",
                "file calls mycallPackage 6 5",
            ],
        );
    }

    #[test]
    fn calls_name_identifiers_and_selections() {
        check(
            r#"{
 a = (x: y x) 1;
 b = (f 1).c 2;
 c = f.${n} 3;
 d = (h) 4;
 e = f.g or k 5;
 s = "t ${u 6} ${v (w 7)}";
 i = if p 1 then q 2 else r 3;
}"#,
            &[
                "+variable a 2 1",
                "+variable b 3 1",
                "+variable c 4 1",
                "+variable d 5 1",
                "+variable e 6 1",
                "+variable s 7 1",
                "+variable i 8 1",
            ],
            &[
                "file calls y 2 9",
                "file calls (f 1).c 3 5",
                "file calls f 3 6",
                "file calls f.${n} 4 5",
                "file calls f.g or k 6 5",
                "file calls u 7 10",
                "file calls v 7 17",
                "file calls w 7 20",
                "file calls p 8 8",
                "file calls q 8 17",
                "file calls r 8 26",
            ],
        );
    }

    #[test]
    fn signatures_are_cut_at_100_utf16_units() {
        let (x97, x98) = ("x".repeat(97), "x".repeat(98));
        let source = format!(
            "{{ a = \"{x97}\"; b = \"{x98}\"; c = \"{0}\"; d = \"x{0}\"; }}",
            "\u{1F600}".repeat(60)
        );
        let emoji = "\u{1F600}".repeat(49);
        assert_eq!(
            signatures(&source),
            [
                format!("= \"{x97}\""),
                // Exactly 100 units already count as cut.
                format!("= \"{x98}\"..."),
                // The reference keeps half of the split pair here.
                format!("= \"{emoji}\u{FFFD}..."),
                format!("= \"x{emoji}..."),
            ]
        );
    }

    #[test]
    fn empty_files_keep_a_file_node_and_malformed_files_defer() {
        check("", &[], &[]);
        let error = crate::extract("a.nix", "nix", "{ a = ");
        assert!(error.unwrap_err().starts_with("defer:"));
    }
}
