// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/solidity.ts, together with the
//! parts of SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns and the
//! 200 unit signature limit count UTF-16 code units. A limit that splits a
//! surrogate pair leaves U+FFFD, since a Rust string cannot hold half of one.
//!
//! Calls are collected from function bodies and function headers only. The
//! reference does not visit initializers or base constructor arguments.

use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Longest event or error signature, in UTF-16 code units.
const SIGNATURE_LIMIT: usize = 200;

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

/// The named field, or the first named child when the field is absent.
fn field_or_first<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
        .or_else(|| node.named_child(0))
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

fn clip(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().take(SIGNATURE_LIMIT).collect();
    String::from_utf16_lossy(&units)
}

/// Drop one optional whitespace character.
fn skip_space(text: &str) -> &str {
    text.strip_prefix(is_space).unwrap_or(text)
}

/// Replace `marker` at every line start with nothing, like a JavaScript
/// `replace(/^.../gm, '')`. `marker` returns the text after a match.
fn strip_lines(text: &str, marker: fn(&str) -> Option<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut line_start = true;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = marker(rest).filter(|_| line_start) {
            let matched = &rest[..rest.len() - after.len()];
            line_start = matched.ends_with(is_line_end);
            rest = after;
            continue;
        }
        out.push(c);
        line_start = is_line_end(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Comment text without its markers. The reference applies the line markers
/// of every language, so `--`, `#` and `%` at a line start go too.
fn clean_comment(comment: &str) -> String {
    let mut text = trim(comment);
    if text.starts_with("/*") {
        text = text[1..].trim_start_matches('*');
        text = text.strip_prefix('!').unwrap_or(text);
        if let Some(inner) = text.strip_suffix("*/") {
            text = inner.trim_end_matches('*');
        }
    }
    let markers: [fn(&str) -> Option<&str>; 5] = [
        |t| {
            let t = t.strip_prefix("//")?;
            Some(skip_space(t.strip_prefix(['/', '!']).unwrap_or(t)))
        },
        |t| t.strip_prefix("--").map(skip_space),
        |t| t.strip_prefix('#').map(skip_space),
        |t| {
            t.starts_with('%')
                .then(|| skip_space(t.trim_start_matches('%')))
        },
        |t| {
            t.trim_start_matches(is_space)
                .strip_prefix('*')
                .map(skip_space)
        },
    ];
    let text = markers
        .into_iter()
        .fold(text.to_string(), |text, marker| strip_lines(&text, marker));
    trim(&text).to_string()
}

/// Inner name of a parenthesized callee such as `(f)`.
fn parenthesized_name(callee: &str) -> Option<&str> {
    let inner = trim(callee.strip_prefix('(')?.strip_suffix(')')?);
    let inner = inner
        .strip_prefix('*')
        .map_or(inner, |t| t.trim_start_matches(is_space));
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    (inner.starts_with(|c: char| word(c) && !c.is_ascii_digit())
        && inner.chars().all(|c| word(c) || c == '.'))
    .then_some(inner)
}

/// Last segment of a constructed type. Text from the first `<` is dropped.
fn constructed_name(text: &str) -> &str {
    let text = match text.find('<') {
        Some(at) if at > 0 => &text[..at],
        _ => text,
    };
    let text = match text.rfind('.').max(text.rfind("::")) {
        Some(at) => {
            let tail = &text[at + 1..];
            tail.strip_prefix([':', '.']).unwrap_or(tail)
        }
        None => text,
    };
    trim(text)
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
    visibility: Option<&'static str>,
    exported: Option<bool>,
    is_static: Option<bool>,
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn name(&self, node: Node<'_>) -> &'a str {
        node.child_by_field_name("name")
            .map_or("", |name| self.text(name))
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
        if name.is_empty() {
            return;
        }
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
            "filePath": self.path, "language": "solidity", "updatedAt": self.now,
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
        if let Some(visibility) = extra.visibility {
            value["visibility"] = visibility.into();
        }
        if let Some(exported) = extra.exported {
            value["isExported"] = exported.into();
        }
        if let Some(is_static) = extra.is_static {
            value["isStatic"] = is_static.into();
        }
        self.nodes.push(value);
        Some(Scope {
            id,
            prefix: format!("{qualified}::"),
        })
    }

    /// Cleaned text of the comments directly before a node. That includes a
    /// comment trailing the previous declaration on its own line.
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

    /// `external` counts as public, since other contracts can call it.
    fn visibility(&self, node: Node<'_>) -> Option<&'static str> {
        named(node)
            .into_iter()
            .filter(|child| child.kind() == "visibility")
            .find_map(|child| match trim(self.text(child)) {
                "public" | "external" => Some("public"),
                "private" => Some("private"),
                "internal" => Some("internal"),
                _ => None,
            })
    }

    /// Parameters, visibility, mutability and return type, in that order
    /// whatever order the source uses. The grammar has no visibility node for
    /// constructors.
    fn signature(&self, node: Node<'_>) -> String {
        let mut params = Vec::new();
        let (mut visibility, mut mutability, mut returns) = (None, None, None);
        for child in named(node) {
            let text = self.text(child);
            match child.kind() {
                "parameter" => params.push(text),
                "visibility" => visibility = Some(text),
                "state_mutability" => mutability = Some(text),
                "return_type_definition" => returns = Some(text),
                _ => {}
            }
        }
        let mut signature = format!("({})", params.join(", "));
        for part in [visibility, mutability, returns].into_iter().flatten() {
            signature.push(' ');
            signature.push_str(part);
        }
        signature
    }

    /// Declare an import and reference the file it names. Imported symbols are
    /// not recorded.
    fn import(&mut self, scope: &Scope, node: Node<'_>) {
        let Some(source) = node.child_by_field_name("source") else {
            return;
        };
        let quotes = ['"', '\''];
        let text = self.text(source);
        let text = text.strip_prefix(quotes).unwrap_or(text);
        let module = trim(text.strip_suffix(quotes).unwrap_or(text));
        let extra = Extra {
            signature: Some(trim(self.text(node)).to_string()),
            ..Extra::default()
        };
        if self.declare(scope, "import", module, node, extra).is_some() {
            self.reference(&scope.id, module, "imports", node);
        }
    }

    /// Declare a contract, library or interface with its bases and members.
    fn contract(&mut self, scope: &Scope, node: Node<'_>) {
        let kind = match node.kind() {
            "interface_declaration" => "interface",
            _ => "class",
        };
        let name = self.name(node);
        let Some(inner) = self.declare(scope, kind, name, node, Extra::default()) else {
            return;
        };
        for base in named(node) {
            if base.kind() != "inheritance_specifier" {
                continue;
            }
            // `lib.Base` is known by its last part.
            let last = base
                .child_by_field_name("ancestor")
                .and_then(|a| named(a).into_iter().rfind(|c| c.kind() == "identifier"));
            if let Some(last) = last {
                self.reference(&inner.id, self.text(last), "extends", node);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.members(&inner, body, true);
        }
    }

    /// Declare a function, modifier, constructor or special function, then
    /// reference its modifiers and what its body calls.
    fn callable(&mut self, scope: &Scope, node: Node<'_>, in_type: bool) {
        let name = match node.kind() {
            "constructor_definition" => "constructor",
            // The unnamed function of old compilers is a fallback.
            "fallback_receive_definition" => node
                .children(&mut node.walk())
                .map(|child| self.text(child))
                .find(|text| matches!(*text, "fallback" | "receive"))
                .unwrap_or("fallback"),
            _ => self.name(node),
        };
        let extra = Extra {
            docstring: self.docstring(node),
            signature: Some(self.signature(node)),
            visibility: self.visibility(node),
            ..Extra::default()
        };
        let kind = if in_type { "method" } else { "function" };
        let Some(inner) = self.declare(scope, kind, name, node, extra) else {
            return;
        };
        // Modifiers run around the body and base constructors before it, so
        // both count as calls.
        for modifier in named(node) {
            if modifier.kind() == "modifier_invocation" {
                let target = modifier.named_child(0);
                if let Some(target) = target.filter(|t| t.kind() == "identifier") {
                    self.reference(&inner.id, self.text(target), "calls", modifier);
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.body(&inner.id, body);
        }
    }

    /// Declare the constants of a file-level declaration. An initializer that
    /// is a plain identifier is declared too, as in the reference.
    fn constant(&mut self, scope: &Scope, node: Node<'_>) {
        for child in named(node) {
            if child.kind() == "identifier" {
                let extra = Extra {
                    docstring: self.docstring(node),
                    exported: Some(false),
                    ..Extra::default()
                };
                self.declare(scope, "constant", self.text(child), child, extra);
            }
        }
    }

    /// Declare the members of a file, contract, struct or enum. Grammar rules
    /// bound the recursion, since contracts cannot nest.
    fn members(&mut self, scope: &Scope, parent: Node<'_>, in_type: bool) {
        for node in named(parent) {
            match node.kind() {
                "import_directive" => self.import(scope, node),
                "contract_declaration" | "library_declaration" | "interface_declaration" => {
                    self.contract(scope, node)
                }
                kind @ ("struct_declaration" | "enum_declaration") => {
                    let kind = kind.trim_end_matches("_declaration");
                    let name = self.name(node);
                    let inner = self.declare(scope, kind, name, node, Extra::default());
                    if let Some(inner) = inner {
                        self.members(&inner, node, true);
                    }
                }
                "enum_value" => {
                    let name = self.text(node);
                    self.declare(scope, "enum_member", name, node, Extra::default());
                }
                "event_definition" | "error_declaration" => {
                    let extra = Extra {
                        signature: Some(clip(trim(self.text(node)))),
                        ..Extra::default()
                    };
                    self.declare(scope, "field", self.name(node), node, extra);
                }
                "function_definition"
                | "modifier_definition"
                | "constructor_definition"
                | "fallback_receive_definition" => self.callable(scope, node, in_type),
                "user_defined_type_definition" => {
                    let extra = Extra {
                        docstring: self.docstring(node),
                        ..Extra::default()
                    };
                    self.declare(scope, "type_alias", self.name(node), node, extra);
                }
                "state_variable_declaration" | "struct_member" if in_type => {
                    let extra = Extra {
                        docstring: self.docstring(node),
                        visibility: self.visibility(node),
                        is_static: Some(false),
                        ..Extra::default()
                    };
                    self.declare(scope, "field", self.name(node), node, extra);
                }
                "constant_variable_declaration" if !in_type => self.constant(scope, node),
                _ => {}
            }
        }
    }

    /// Preorder walk with an explicit stack, so nesting cannot overflow ours.
    fn body(&mut self, from: &str, body: Node<'_>) {
        let mut stack = vec![body];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "call_expression" | "emit_statement" | "revert_statement" => {
                    if let Some(name) = self.callee(node) {
                        self.reference(from, &name, "calls", node);
                    }
                }
                // The reference treats call options, `f{value: 1}`, like a
                // struct literal and reports `f` as constructed.
                kind @ ("new_expression" | "struct_expression") => {
                    let field = match kind {
                        "new_expression" => "name",
                        _ => "type",
                    };
                    if let Some(target) = field_or_first(node, field) {
                        let name = constructed_name(self.text(target));
                        self.reference(from, name, "instantiates", node);
                    }
                }
                _ => {}
            }
            stack.extend(named(node).into_iter().rev());
        }
    }

    /// What a call, `emit` or `revert` names. A simple receiver is kept, a
    /// computed one is dropped. Methods of literals give `None`.
    fn callee(&self, node: Node<'_>) -> Option<String> {
        let target = field_or_first(node, "function")?;
        let mut name = self.text(target);
        if target.kind() == "member_expression" {
            let property = target
                .child_by_field_name("property")
                .or_else(|| target.named_child(1))?;
            let receiver = field_or_first(target, "object")?;
            name = self.text(property);
            match receiver.kind() {
                "string" | "string_literal" | "number_literal" | "boolean_literal" | "true"
                | "false" => return None,
                "identifier"
                    if !matches!(self.text(receiver), "this" | "super" | "self" | "cls") =>
                {
                    return Some(format!("{}.{name}", self.text(receiver)));
                }
                _ => {}
            }
        }
        Some(parenthesized_name(name).unwrap_or(name).to_string())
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
        "filePath": path, "language": "solidity", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source,
        ascii: source.is_ascii(),
        now,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
    };
    let scope = Scope {
        id: file_id,
        prefix: String::new(),
    };
    extractor.members(&scope, root, false);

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
        let mut result = crate::extract(path, "solidity", source).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert, in order, `kind qualified-name line column` for each symbol and
    /// `owner kind name line column` for each reference. Containment must
    /// agree with the qualified name.
    fn check(source: &str, symbols: &[&str], references: &[&str]) {
        let result = run("a.sol", source);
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
                format!("{kind} {qualified} {} {}", n["startLine"], n["startColumn"])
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
        let result = run("a.sol", source);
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
        let file = "file:m/a.sol";
        let class = "class:d69600d73c504b9732afa8cfbad0e5a4";
        let method = "method:ed5f4bd19c984b0985c3b6c01f0eeb89";
        assert_eq!(
            run(
                "m/a.sol",
                "/* \u{1F600} */ contract C {\r\n  /* \u{E9} */ function f() private { g(unicode\"\u{1F600}\"); h(); }\r\n}\r\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "a.sol", "qualifiedName": "m/a.sol",
                    "filePath": "m/a.sol", "language": "solidity", "isExported": false,
                    "startLine": 1, "endLine": 4, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": class, "kind": "class", "name": "C", "qualifiedName": "C",
                    "filePath": "m/a.sol", "language": "solidity",
                    "startLine": 1, "endLine": 3, "startColumn": 9, "endColumn": 1,
                }, {
                    "id": method, "kind": "method", "name": "f", "qualifiedName": "C::f",
                    "filePath": "m/a.sol", "language": "solidity",
                    "startLine": 2, "endLine": 2, "startColumn": 10, "endColumn": 55,
                    "docstring": "\u{E9}", "signature": "() private", "visibility": "private",
                }],
                "edges": [
                    {"source": file, "target": class, "kind": "contains"},
                    {"source": class, "target": method, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": method, "referenceName": "g",
                    "referenceKind": "calls", "line": 2, "column": 33,
                }, {
                    "fromNodeId": method, "referenceName": "h",
                    "referenceKind": "calls", "line": 2, "column": 49,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn contracts_open_scopes_and_name_their_bases() {
        let source = r#"pragma solidity ^0.8.20;
interface I is J { function f(uint a) external returns (bool); }
library L { function g() internal pure {} }
abstract contract C is I, lib.Base, O(h(1)) {
  using L for uint;
  uint public x = h(2);
  struct S { uint a; mapping(address => uint) m; }
  enum K { P, Q }
  type T is uint8;
  event E(uint indexed a);
  error R();
}"#;
        check(
            source,
            &[
                "interface I 2 0",
                "method I::f 2 19",
                "class L 3 0",
                "method L::g 3 12",
                "class C 4 0",
                "field C::x 6 2",
                "struct C::S 7 2",
                "field C::S::a 7 13",
                "field C::S::m 7 21",
                "enum C::K 8 2",
                "enum_member C::K::P 8 11",
                "enum_member C::K::Q 8 14",
                "type_alias C::T 9 2",
                "field C::E 10 2",
                "field C::R 11 2",
            ],
            &[
                "I extends J 2 0",
                "C extends I 4 0",
                "C extends Base 4 0",
                "C extends O 4 0",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "(uint a) external returns (bool)",
                "-",
                "() internal pure",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "event E(uint indexed a);",
                "error R();",
            ],
        );
        property(
            source,
            "isStatic",
            &[
                "-", "-", "-", "-", "-", "false", "-", "false", "false", "-", "-", "-", "-", "-",
                "-",
            ],
        );
    }

    #[test]
    fn callables_reorder_signatures_and_call_their_modifiers() {
        let source = r#"contract C {
  constructor(uint q) O(h(q)) lib.Base(2) public { k(); }
  receive() external payable { r(); }
  fallback() external {}
  function () external {}
  modifier m(uint z) virtual { n(z); _; }
  modifier p { _; }
  function a(uint, S memory s) view external virtual override(I) m(1) p returns (uint b, uint) {}
  function i() internal {}
  function v() private;
}
function free(uint a) pure returns (uint) { return g(a); }"#;
        check(
            source,
            &[
                "class C 1 0",
                "method C::constructor 2 2",
                "method C::receive 3 2",
                "method C::fallback 4 2",
                "method C::fallback 5 2",
                "method C::m 6 2",
                "method C::p 7 2",
                "method C::a 8 2",
                "method C::i 9 2",
                "method C::v 10 2",
                "function free 12 0",
            ],
            &[
                "C::constructor calls O 2 22",
                "C::constructor calls lib 2 30",
                "C::constructor calls k 2 51",
                "C::receive calls r 3 31",
                "C::m calls n 6 31",
                "C::a calls m 8 65",
                "C::a calls p 8 70",
                "free calls g 12 51",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "(uint q)",
                "() external payable",
                "() external",
                "() external",
                "(uint z)",
                "()",
                "(uint, S memory s) external view returns (uint b, uint)",
                "() internal",
                "() private",
                "(uint a) pure returns (uint)",
            ],
        );
        property(
            source,
            "visibility",
            &[
                "-", "-", "public", "public", "public", "-", "-", "public", "internal", "private",
                "-",
            ],
        );
    }

    #[test]
    fn imports_reference_paths_and_ignore_names() {
        let source = r#"import "./a.sol";
import * as X from './b.sol';
import {A as B, C} from " @oz/c.sol ";
import "";"#;
        check(
            source,
            &[
                "import ./a.sol 1 0",
                "import ./b.sol 2 0",
                "import @oz/c.sol 3 0",
            ],
            &[
                "file imports ./a.sol 1 0",
                "file imports ./b.sol 2 0",
                "file imports @oz/c.sol 3 0",
            ],
        );
        property(
            source,
            "signature",
            &[
                "import \"./a.sol\";",
                "import * as X from './b.sol';",
                "import {A as B, C} from \" @oz/c.sol \";",
            ],
        );
    }

    #[test]
    fn file_constants_include_identifier_initializers() {
        let source = "uint constant A = 1;\nuint constant B = A;\nuint constant D = f(A);";
        check(
            source,
            &[
                "constant A 1 14",
                "constant B 2 14",
                "constant A 2 18",
                "constant D 3 14",
            ],
            &[],
        );
        property(source, "isExported", &["false"; 4]);
    }

    #[test]
    fn calls_keep_simple_receivers() {
        check(
            r#"contract C { function a() public {
 lib.go(1); this.b(); super.c(); x.y.d(2);
 I(x).e(k(1)); "s".q(); payable(x).t(1);
 (f)(1); (lib.f)(1); arr[0](1); uint(5);
 revert E(1); revert("x"); revert lib.F(); revert();
 emit G(1); emit lib.H(2);
 try z.w() returns (uint) { r(); } catch { s(); }
 unchecked { u(); }
 assembly { let l := mload(0x40) }
} }"#,
            &["class C 1 0", "method C::a 1 13"],
            &[
                "C::a calls lib.go 2 1",
                "C::a calls b 2 12",
                "C::a calls c 2 22",
                "C::a calls d 2 33",
                "C::a calls e 3 1",
                "C::a calls I 3 1",
                "C::a calls k 3 8",
                "C::a calls t 3 24",
                "C::a calls f 4 1",
                "C::a calls lib.f 4 9",
                "C::a calls arr[0] 4 21",
                "C::a calls E 5 1",
                "C::a calls (\"x\") 5 14",
                "C::a calls lib.F 5 27",
                "C::a calls () 5 43",
                "C::a calls G 6 1",
                "C::a calls lib.H 6 12",
                "C::a calls z.w 7 5",
                "C::a calls r 7 28",
                "C::a calls s 7 43",
                "C::a calls u 8 13",
            ],
        );
    }

    #[test]
    fn construction_and_call_options_instantiate() {
        check(
            r#"contract C { function a() public {
 new Foo(1);
 new uint[](2);
 x.y{gas: k(1)}(2);
 new Foo{salt: 1}(2);
} }"#,
            &["class C 1 0", "method C::a 1 13"],
            &[
                "C::a calls new Foo 2 1",
                "C::a instantiates Foo 2 1",
                "C::a calls new uint[] 3 1",
                "C::a instantiates uint[] 3 1",
                "C::a calls x.y{gas: k(1)} 4 1",
                "C::a instantiates y 4 1",
                "C::a calls k 4 10",
                "C::a calls new Foo{salt: 1} 5 1",
                "C::a instantiates new Foo 5 1",
                "C::a instantiates Foo 5 1",
            ],
        );
    }

    #[test]
    fn docstrings_join_the_comments_before_a_declaration() {
        let source = r#"/// not on contracts
contract C {
  /// @notice one
  //! two
  function a() public {} // trailing
  uint x;
  /**
   * three
   *
   * # four
   */
  modifier m() { _; }
  /**/
  uint y;
  //
  uint z;
  /*! five **/ type T is uint8;
  // unused
  event E();
}"#;
        property(
            source,
            "docstring",
            &[
                "-",
                "@notice one\ntwo",
                "trailing",
                "three\n# four",
                "/",
                "",
                "five",
                "-",
            ],
        );
    }

    #[test]
    fn event_signatures_are_cut_at_200_utf16_units() {
        let source = format!(
            "contract C {{ event E(uint a /* {} */); }}",
            "\u{1F600}".repeat(120)
        );
        let expected = format!("event E(uint a /* {}", "\u{1F600}".repeat(91));
        property(&source, "signature", &["-", &expected]);
    }

    #[test]
    fn empty_files_keep_a_file_node_and_malformed_files_defer() {
        check("", &[], &[]);
        let error = crate::extract("a.sol", "solidity", "contract C { function");
        assert!(error.unwrap_err().starts_with("defer:"));
    }
}
