// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/vbnet.ts, together with the parts
//! of SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns count
//! UTF-16 code units. All walks use an explicit stack, so deeply nested
//! expressions cannot overflow ours.
//!
//! Behaviour kept from the reference:
//! - Only the first namespace of a file becomes a node. It contains the whole
//!   file, imports and other namespaces included.
//! - Initializers and accessors of properties and fields are not visited, nor
//!   are custom events. Operators have no symbol, so their calls belong to
//!   the type.
//! - `F(1)` can be a call or an indexed read, and both count as a call.
//! - Comments keep their `'` markers in docstrings.
//!
//! Unlike the reference, structures have all their members. It drops an empty
//! structure and otherwise visits only the parts of the first member.

use crate::value::{json, Value};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Type arguments up to the first closing parenthesis, so nested ones leave
/// parentheses behind.
static TYPE_ARGUMENTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*(?i:of)(?-u:\b)[^)]*\)").expect("the pattern is a valid constant")
});

/// Attributes between `As` and the type of a result.
static RESULT_ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i:[)\w\]]\s+As)[ \t]+(<[^<>"'\r\n]*>)[ \t]*[\w\[]"#)
        .expect("the pattern is a valid constant")
});

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

/// Trim whitespace as JavaScript defines it.
fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

/// A character of JavaScript's `\w`.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_method(kind: &str) -> bool {
    matches!(
        kind,
        "method_declaration"
            | "external_method_declaration"
            | "interface_method_declaration"
            | "abstract_method_declaration"
    )
}

/// Source for the parser. The grammar has no attributes of a result, as in
/// `Function F() As <MarshalAs(UnmanagedType.Bool)> Boolean`, and drops such functions.
/// Spaces take their place, so that all positions stay.
pub(crate) fn mend(source: &str) -> Cow<'_, str> {
    let source = with_final_newline(source);
    if !RESULT_ATTRIBUTE.is_match(&source) {
        return source;
    }
    let mut mended = source.into_owned();
    let found = RESULT_ATTRIBUTE.captures_iter(&mended);
    let ranges: Vec<_> = found.filter_map(|c| Some(c.get(1)?.range())).collect();
    for range in ranges {
        let blank = " ".repeat(range.len());
        mended.replace_range(range, &blank);
    }
    mended.into()
}

/// Source that ends with a newline. The grammar has no end-of-file token, so
/// parse this text instead of a file whose last line is not terminated.
pub(crate) fn with_final_newline(source: &str) -> Cow<'_, str> {
    if source.ends_with('\n') {
        source.into()
    } else {
        format!("{source}\n").into()
    }
}

#[derive(Clone)]
struct Scope {
    id: String,
    /// Qualified name followed by `::`, or empty for the file.
    prefix: String,
    /// Whether declarations here are members of a type.
    is_type: bool,
}

/// Properties that only some symbols have.
#[derive(Default)]
struct Extra {
    docstring: Option<String>,
    signature: Option<String>,
    visibility: Option<&'static str>,
    exported: Option<bool>,
    is_async: Option<bool>,
    is_static: Option<bool>,
    return_type: Option<String>,
}

/// A pending step. The last one pushed runs first.
enum Work<'t> {
    /// Visit a node outside any method.
    Visit(Node<'t>),
    /// Visit a node in a method, where only types are declared.
    Body(Node<'t>),
    /// Close the innermost scope.
    Leave,
}

struct Extractor<'a, 't> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
    scopes: Vec<Scope>,
    work: Vec<Work<'t>>,
}

impl<'a, 't> Extractor<'a, 't> {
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

    fn scope(&self) -> &Scope {
        self.scopes.last().expect("the file scope is never closed")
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

    /// Add a symbol to the innermost scope and return the scope it can open.
    /// A symbol without a name is dropped.
    fn declare(&mut self, kind: &str, name: &str, node: Node<'_>, extra: Extra) -> Option<Scope> {
        if name.is_empty() {
            return None;
        }
        let (start, end) = (node.start_position(), node.end_position());
        let line = start.row + 1;
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{line}", self.path));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{kind}:{hex}");
        let scope = self.scope();
        let qualified = format!("{}{name}", scope.prefix);
        let edge = json!({"source": scope.id, "target": id, "kind": "contains"});
        self.edges.push(edge);
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "vbnet", "updatedAt": self.now,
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
        if let Some(is_async) = extra.is_async {
            value["isAsync"] = is_async.into();
        }
        if let Some(is_static) = extra.is_static {
            value["isStatic"] = is_static.into();
        }
        if let Some(return_type) = extra.return_type {
            value["returnType"] = return_type.into();
        }
        self.nodes.push(value);
        Some(Scope {
            id,
            prefix: format!("{qualified}::"),
            is_type: matches!(kind, "class" | "struct" | "interface" | "enum"),
        })
    }

    /// Open a scope for the steps that `add` pushes.
    fn within(&mut self, scope: Scope, add: impl FnOnce(&mut Self)) {
        self.scopes.push(scope);
        self.work.push(Work::Leave);
        add(self);
    }

    fn visit_children(&mut self, node: Node<'t>) {
        let children = named(node).into_iter().rev();
        self.work.extend(children.map(Work::Visit));
    }

    fn body_children(&mut self, node: Node<'t>) {
        let children = named(node).into_iter().rev();
        self.work.extend(children.map(Work::Body));
    }

    /// The comments directly before a node, one per line.
    fn docstring(&self, node: Node<'_>) -> Option<String> {
        let mut comments = Vec::new();
        let mut sibling = node.prev_named_sibling();
        while let Some(comment) = sibling.filter(|s| s.kind() == "comment") {
            comments.push(trim(self.text(comment)));
            sibling = comment.prev_named_sibling();
        }
        comments.reverse();
        (!comments.is_empty()).then(|| trim(&comments.join("\n")).to_string())
    }

    /// Whether one of a declaration's modifiers passes a test. Modifiers are
    /// lower-cased, and `Protected Friend` is a single one.
    fn modifier(&self, node: Node<'_>, test: impl Fn(&str) -> bool) -> bool {
        named(node).into_iter().any(|child| {
            child.kind() == "member_modifier" && test(&self.text(child).to_ascii_lowercase())
        })
    }

    fn visibility(&self, node: Node<'_>) -> &'static str {
        let is_protected = |modifier: &str| {
            let mut words = modifier.split_whitespace();
            words.next() == Some("protected")
                && matches!(words.next(), None | Some("friend"))
                && words.next().is_none()
        };
        if self.modifier(node, |m| m == "private") {
            "private"
        } else if self.modifier(node, is_protected) {
            "protected"
        } else if self.modifier(node, |m| m == "friend") {
            "internal"
        } else {
            "public"
        }
    }

    fn is_static(&self, node: Node<'_>) -> bool {
        self.modifier(node, |m| m == "shared")
    }

    /// `Const`, or `Shared ReadOnly` as `static readonly` in C#. All of a module is shared.
    fn is_constant(&self, node: Node<'_>) -> bool {
        let shared = || {
            let body = node.parent();
            self.is_static(node) || body.is_some_and(|p| p.kind() == "module_declaration")
        };
        self.modifier(node, |m| m == "const")
            || self.modifier(node, |m| m == "readonly") && shared()
    }

    /// The simple name of a declared return type, unless it is predefined, an
    /// array or has nested type arguments.
    fn return_type(&self, node: Node<'_>) -> Option<String> {
        let clause = named(node).into_iter().find(|c| c.kind() == "as_clause")?;
        let declared = clause.child_by_field_name("declared_type")?;
        if matches!(declared.kind(), "predefined_type" | "array_type") {
            return None;
        }
        let text = trim(self.text(declared)).trim_end_matches('?');
        let text = TYPE_ARGUMENTS.replace_all(text, "");
        let name = trim(text.rsplit('.').next()?);
        (name.starts_with(|c: char| is_word(c) && !c.is_ascii_digit()) && name.chars().all(is_word))
            .then(|| name.to_string())
    }

    /// Reference the types of `Inherits` and `Implements` statements, without
    /// namespaces and type arguments.
    fn inheritance(&mut self, node: Node<'_>, from: &str) {
        for statement in named(node) {
            let kind = match statement.kind() {
                "inherits_statement" => "extends",
                "implements_statement" => "implements",
                _ => continue,
            };
            for base in named(statement) {
                if matches!(
                    base.kind(),
                    "simple_name" | "qualified_name" | "generic_name" | "global_qualified_name"
                ) {
                    let name = TYPE_ARGUMENTS.replace_all(self.text(base), "");
                    let name = name.rsplit('.').next().unwrap_or(&name);
                    self.reference(from, trim(name), kind, base);
                }
            }
        }
    }

    /// Declare a class, module, structure, interface or enumeration and queue
    /// its members. Returns false for any other node.
    fn named_type(&mut self, node: Node<'t>) -> bool {
        let kind = match node.kind() {
            "class_declaration" | "module_declaration" => "class",
            "structure_declaration" => "struct",
            "interface_declaration" => "interface",
            "enum_declaration" => "enum",
            _ => return false,
        };
        let extra = Extra {
            docstring: self.docstring(node),
            visibility: (kind != "interface").then(|| self.visibility(node)),
            ..Extra::default()
        };
        let Some(scope) = self.declare(kind, self.name(node), node, extra) else {
            return true;
        };
        self.inheritance(node, &scope.id);
        self.within(scope, |this| this.visit_children(node));
        true
    }

    /// Declare a method and queue all of it, since the grammar gives its
    /// statements no node of their own.
    fn method(&mut self, node: Node<'t>) {
        let kind = match self.scope().is_type {
            true => "method",
            false => "function",
        };
        let extra = Extra {
            docstring: self.docstring(node),
            visibility: Some(self.visibility(node)),
            is_async: Some(self.modifier(node, |m| m == "async")),
            is_static: Some(self.is_static(node)),
            return_type: self.return_type(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare(kind, self.name(node), node, extra) {
            self.within(scope, |this| this.body_children(node));
        }
    }

    /// Declare a property or each name of a field declaration. A signature is
    /// the first other part of the declaration, mostly an attribute list or a
    /// modifier, followed by the name.
    fn member(&mut self, node: Node<'_>) {
        let is_property = node.kind() != "field_declaration";
        let name_kind = match is_property {
            true => "identifier",
            false => "variable_declarator",
        };
        let children = named(node);
        let first = children.iter().find(|c| c.kind() != name_kind);
        let first = first.map_or("", |first| self.text(*first));
        let docstring = self.docstring(node);
        let visibility = self.visibility(node);
        let is_static = self.is_static(node);
        let extra = |name: &str| Extra {
            docstring: docstring.clone(),
            signature: Some(match first {
                "" => name.to_string(),
                first => format!("{first} {name}"),
            }),
            visibility: Some(visibility),
            is_static: Some(is_static),
            ..Extra::default()
        };
        if is_property {
            let name = self.name(node);
            self.declare("property", name, node, extra(name));
            return;
        }
        let kind = match self.is_constant(node) {
            true => "constant",
            false => "field",
        };
        for declarator in children {
            if declarator.kind() == "variable_declarator" {
                let name = self.name(declarator);
                self.declare(kind, name, declarator, extra(name));
            }
        }
    }

    /// Declare the names of a `Dim` statement outside any type, such as in an
    /// `If` block of a script.
    fn variables(&mut self, node: Node<'_>) {
        let docstring = self.docstring(node);
        for declarator in named(node) {
            if declarator.kind() == "variable_declarator" {
                let extra = Extra {
                    docstring: docstring.clone(),
                    exported: Some(false),
                    ..Extra::default()
                };
                self.declare("variable", self.name(declarator), declarator, extra);
            }
        }
    }

    /// Declare and reference an imported namespace or type. The reference does
    /// not look for generic names, so `Imports L = List(Of T)` imports `L`.
    fn import(&mut self, node: Node<'_>) {
        let target = named(node).into_iter().rfind(|c| {
            matches!(
                c.kind(),
                "qualified_name" | "simple_name" | "global_qualified_name" | "identifier"
            )
        });
        let Some(target) = target else {
            return;
        };
        let name = self.text(target);
        let extra = Extra {
            signature: Some(trim(self.text(node)).to_string()),
            ..Extra::default()
        };
        self.declare("import", name, node, extra);
        let from = self.scope().id.clone();
        self.reference(&from, name, "imports", node);
    }

    /// Record a call or an instantiation, if the node is one. The caller
    /// queues the arguments.
    fn call(&mut self, node: Node<'_>) {
        let (name, kind) = match node.kind() {
            "invocation_expression"
            | "array_access_expression"
            | "generic_invocation_expression" => (self.callee(node), "calls"),
            "object_creation_expression" => (self.created(node), "instantiates"),
            // `New Foo(1)` looks like an array with one bound.
            "array_creation_expression" => {
                let element = node.child_by_field_name("type").map(|t| t.kind());
                if matches!(element, None | Some("predefined_type" | "array_type"))
                    || named(node).iter().any(|c| c.kind() == "array_initializer")
                {
                    return;
                }
                (self.created(node), "instantiates")
            }
            _ => return,
        };
        let from = self.scope().id.clone();
        self.reference(&from, &name, kind, node);
    }

    /// The called name, with its receiver if that is a plain identifier. Empty
    /// if there is no static name.
    fn callee(&self, node: Node<'_>) -> String {
        let callee = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("array"));
        let Some(callee) = callee else {
            return String::new();
        };
        match callee.kind() {
            "identifier" => self.text(callee).to_string(),
            "member_access_expression" => {
                let member = callee.child_by_field_name("member");
                let member = member.map_or("", |member| self.text(member));
                let receiver = callee
                    .child_by_field_name("object")
                    .filter(|r| r.kind() == "identifier")
                    .map(|r| self.text(r))
                    .filter(|r| {
                        !["me", "mybase", "myclass"]
                            .iter()
                            .any(|own| r.eq_ignore_ascii_case(own))
                    });
                match receiver {
                    Some(receiver) if !member.is_empty() => format!("{receiver}.{member}"),
                    _ => member.to_string(),
                }
            }
            _ => String::new(),
        }
    }

    /// The created type without its namespace and type arguments.
    fn created(&self, node: Node<'_>) -> String {
        let created = node
            .child_by_field_name("type")
            .or_else(|| node.named_child(0));
        let text = created.map_or("", |created| self.text(created));
        // Text that starts with a parenthesis, a tuple type, is kept.
        let text = match text.find('(') {
            Some(at) if at > 0 => &text[..at],
            _ => text,
        };
        trim(text.rsplit('.').next().unwrap_or(text)).to_string()
    }

    /// Declare what a node declares and queue what it contains.
    fn visit(&mut self, node: Node<'t>) {
        let in_type = self.scope().is_type;
        match node.kind() {
            "event_declaration" | "custom_event_declaration" => {
                self.declare("field", self.name(node), node, Extra::default());
            }
            "constructor_declaration" => {
                if let Some(scope) = self.declare("method", "New", node, Extra::default()) {
                    self.within(scope, |this| this.body_children(node));
                }
            }
            kind if is_method(kind) => self.method(node),
            "property_declaration"
            | "interface_property_declaration"
            | "abstract_property_declaration"
            | "field_declaration"
                if in_type =>
            {
                self.member(node);
            }
            "enum_member_declaration" if in_type => {
                self.declare("enum_member", self.name(node), node, Extra::default());
            }
            "declaration_statement" if !in_type => self.variables(node),
            _ => {
                if self.named_type(node) {
                    return;
                }
                match node.kind() {
                    "delegate_declaration" => {
                        let extra = Extra {
                            docstring: self.docstring(node),
                            ..Extra::default()
                        };
                        self.declare("type_alias", self.name(node), node, extra);
                    }
                    "imports_statement" => self.import(node),
                    _ => self.call(node),
                }
                self.visit_children(node);
            }
        }
    }

    fn run(&mut self, root: Node<'t>) {
        let namespace = named(root)
            .into_iter()
            .find(|c| c.kind() == "namespace_declaration");
        if let Some(namespace) = namespace {
            let name = self.name(namespace);
            let scope = self.declare("namespace", name, namespace, Extra::default());
            self.scopes.extend(scope);
        }
        self.work.push(Work::Visit(root));
        while let Some(work) = self.work.pop() {
            match work {
                Work::Visit(node) => self.visit(node),
                Work::Body(node) => {
                    if !self.named_type(node) {
                        self.call(node);
                        self.body_children(node);
                    }
                }
                Work::Leave => {
                    self.scopes.pop();
                }
            }
        }
    }
}

/// Extract a file whose tree `root` was parsed from `with_final_newline` of
/// `source`. Either text can be passed here.
pub(crate) fn extract(path: &str, source: &str, root: Node<'_>) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let source = with_final_newline(source);
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "vbnet", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source: &source,
        ascii: source.is_ascii(),
        now,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
        scopes: vec![Scope {
            id: file_id,
            prefix: String::new(),
            is_type: false,
        }],
        work: Vec::new(),
    };
    extractor.run(root);

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

// Expected values, IDs included, came from the TypeScript extractor.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract as the caller does and drop the wall-clock field after checking
    /// it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::vbnet_language()).unwrap();
        let tree = parser.parse(&*with_final_newline(source), None).unwrap();
        assert!(!tree.root_node().has_error(), "{source}");
        let mut result = extract(path, source, tree.root_node()).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    fn list<'v>(result: &'v Value, key: &str) -> &'v Vec<Value> {
        result[key].as_array().unwrap()
    }

    /// Qualified name of the symbol with an ID, or `file`.
    fn owner<'v>(result: &'v Value, id: &Value) -> &'v str {
        let node = list(result, "nodes").iter().find(|n| &n["id"] == id);
        match node.unwrap()["kind"].as_str().unwrap() {
            "file" => "file",
            _ => node.unwrap()["qualifiedName"].as_str().unwrap(),
        }
    }

    /// Assert, in order, `kind qualified-name line column` for each symbol and
    /// `owner kind name line column` for each reference. Containment must
    /// agree with the qualified name.
    fn check(source: &str, symbols: &[&str], references: &[&str]) {
        let result = run("m/U.vb", source);
        let nodes = list(&result, "nodes");
        let edges = list(&result, "edges");
        assert_eq!(edges.len() + 1, nodes.len(), "{source}");
        let found: Vec<_> = nodes[1..]
            .iter()
            .zip(edges)
            .map(|(n, e)| {
                assert_eq!(
                    (&n["id"], "contains"),
                    (&e["target"], e["kind"].as_str().unwrap())
                );
                let (kind, name) = (n["kind"].as_str().unwrap(), n["name"].as_str().unwrap());
                let qualified = n["qualifiedName"].as_str().unwrap();
                match owner(&result, &e["source"]) {
                    "file" => assert_eq!(qualified, name),
                    parent => assert_eq!(qualified, format!("{parent}::{name}")),
                }
                format!("{kind} {qualified} {} {}", n["startLine"], n["startColumn"])
            })
            .collect();
        assert_eq!(found, symbols, "{source}");
        let found: Vec<_> = list(&result, "unresolvedReferences")
            .iter()
            .map(|r| {
                format!(
                    "{} {} {} {} {}",
                    owner(&result, &r["fromNodeId"]),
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
        let result = run("m/U.vb", source);
        let found: Vec<_> = list(&result, "nodes")[1..]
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
        let file = "file:m/U.vb";
        let import = "import:fff3afd5dbb05f70a00e3594a8a744e8";
        let class = "class:46c2576f2db0e3681cd1bed94e8872d0";
        let method = "method:cc2cfdb37cdf6af14fe538d3b302ecdf";
        assert_eq!(
            run(
                "m/U.vb",
                "Imports Sys\r\n' \u{1F600}\r\nPublic Class \u{C9}t\u{E9}\r\n  ' \u{1F600} doc\r\n  Shared Async Function F(a As X) As Task(Of X)\r\n    Dim s = \"\u{1F600}\" & G(\"\u{1F600}\") & H()\r\n  End Function\r\nEnd Class\r\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "U.vb", "qualifiedName": "m/U.vb",
                    "filePath": "m/U.vb", "language": "vbnet", "startLine": 1, "endLine": 9,
                    "startColumn": 0, "endColumn": 0, "isExported": false,
                }, {
                    "id": import, "kind": "import", "name": "Sys", "qualifiedName": "Sys",
                    "filePath": "m/U.vb", "language": "vbnet", "startLine": 1, "endLine": 3,
                    "startColumn": 0, "endColumn": 0,
                    "signature": "Imports Sys\r\n' \u{1F600}",
                }, {
                    "id": class, "kind": "class", "name": "\u{C9}t\u{E9}",
                    "qualifiedName": "\u{C9}t\u{E9}", "filePath": "m/U.vb",
                    "language": "vbnet", "startLine": 3, "endLine": 9, "startColumn": 0,
                    "endColumn": 0, "visibility": "public",
                }, {
                    "id": method, "kind": "method", "name": "F",
                    "qualifiedName": "\u{C9}t\u{E9}::F", "filePath": "m/U.vb",
                    "language": "vbnet", "startLine": 5, "endLine": 8, "startColumn": 2,
                    "endColumn": 0, "docstring": "' \u{1F600} doc", "visibility": "public",
                    "isAsync": true, "isStatic": true, "returnType": "Task",
                }],
                "edges": [
                    {"source": file, "target": import, "kind": "contains"},
                    {"source": file, "target": class, "kind": "contains"},
                    {"source": class, "target": method, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": file, "referenceName": "Sys", "referenceKind": "imports",
                    "line": 1, "column": 0,
                }, {
                    "fromNodeId": method, "referenceName": "G", "referenceKind": "calls",
                    "line": 6, "column": 19,
                }, {
                    "fromNodeId": method, "referenceName": "H", "referenceKind": "calls",
                    "line": 6, "column": 29,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn types_and_members_with_their_properties() {
        let source = r#"Friend Class C(Of T)
  Inherits N.Base(Of T)
  Implements IA, N.IB(Of A.B)
  <Attr("x")> Private Shared a, b As New List(Of String)(3)
  Dim c% = Skipped(1)
  WithEvents d As Button
  Public Const K As Integer = 3
  Protected Friend Property P As String = Skipped(2)
  ReadOnly Property Q(i As Integer) As Integer
    Get
      Return Skipped(3)
    End Get
  End Property
  Property R = 5
  Property S
  MustOverride ReadOnly Property U As String
  Public Event E(x As Integer)
  Custom Event F As Handler
    AddHandler(v As Handler)
      Skipped(4)
    End AddHandler
  End Event
  Operator +(x As C, y As C) As C
    Dim z = Add(x, y)
    Return z
  End Operator
  Private Enum G As Byte
    One = Skipped(5)
    Two
  End Enum
  Delegate Sub H(Optional x As Integer = Used(6))
  Class I
  End Class
End Class
Module M
  Sub Go() Handles x.Click
  End Sub
End Module
Interface J
  Inherits IA, IB
  Event Missing(x As Integer)
  Function A(x As Integer) As Foo
  Property B(i As Integer) As String
End Interface"#;
        check(
            source,
            &[
                "class C 1 0",
                "field C::a 4 29",
                "field C::b 4 32",
                "field C::c% 5 6",
                "field C::d 6 13",
                "constant C::K 7 15",
                "property C::P 8 2",
                "property C::Q 9 2",
                "property C::R 14 2",
                "property C::S 15 2",
                "property C::U 16 2",
                "field C::E 17 2",
                "field C::F 18 2",
                "enum C::G 27 2",
                "enum_member C::G::One 28 4",
                "enum_member C::G::Two 29 4",
                "type_alias C::H 31 2",
                "class C::I 32 2",
                "class M 35 0",
                "method M::Go 36 2",
                "interface J 39 0",
                "method J::A 42 2",
                "property J::B 43 2",
            ],
            &[
                "C extends Base 2 11",
                "C implements IA 3 13",
                "C implements IB 3 17",
                "C calls Add 24 12",
                "C calls Used 31 41",
                "J extends IA 40 11",
                "J extends IB 40 15",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "<Attr(\"x\")> a",
                "<Attr(\"x\")> b",
                "Dim c%",
                "WithEvents d",
                "Public K",
                "Protected Friend P",
                "ReadOnly Q",
                "5 R",
                "S",
                "ReadOnly U",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "(i As Integer) B",
            ],
        );
        property(
            source,
            "visibility",
            &[
                "internal",
                "private",
                "private",
                "public",
                "public",
                "public",
                "protected",
                "public",
                "public",
                "public",
                "public",
                "-",
                "-",
                "private",
                "-",
                "-",
                "-",
                "public",
                "public",
                "public",
                "-",
                "public",
                "public",
            ],
        );
        property(
            source,
            "isStatic",
            &[
                "-", "true", "true", "false", "false", "false", "false", "false", "false", "false",
                "false", "-", "-", "-", "-", "-", "-", "-", "-", "false", "-", "false", "false",
            ],
        );
    }

    #[test]
    fn methods_have_modifiers_and_return_types() {
        let source = r#"Class C
  Private Shared Async Function A() As Task(Of N.T)
  End Function
  protected friend Function B() As N.Foo?
  End Function
  Friend Function D() As List(Of List(Of X))
  End Function
  Friend Protected Function E() As Integer
  End Function
  Private Protected Function F() As Foo()
  End Function
  Function G() As Dictionary(Of A.B, C)
  End Function
  Function H()
  End Function
  Public MustOverride Function I() As Foo
  Private Declare Auto Function J Lib "u.dll" Alias "M" (ByVal h As IntPtr) As Integer
  Function K() As Global.N.Foo
  End Function
  Function L() As [Foo]
  End Function
  Sub New()
  End Sub
End Class"#;
        check(
            source,
            &[
                "class C 1 0",
                "method C::A 2 2",
                "method C::B 4 2",
                "method C::D 6 2",
                "method C::E 8 2",
                "method C::F 10 2",
                "method C::G 12 2",
                "method C::H 14 2",
                "method C::I 16 2",
                "method C::J 17 2",
                "method C::K 18 2",
                "method C::L 20 2",
                "method C::New 22 2",
            ],
            &[],
        );
        property(
            source,
            "visibility",
            &[
                "public",
                "private",
                "protected",
                "internal",
                "protected",
                "public",
                "public",
                "public",
                "public",
                "private",
                "public",
                "public",
                "-",
            ],
        );
        property(
            source,
            "isAsync",
            &[
                "-", "true", "false", "false", "false", "false", "false", "false", "false",
                "false", "false", "false", "-",
            ],
        );
        property(
            source,
            "isStatic",
            &[
                "-", "true", "false", "false", "false", "false", "false", "false", "false",
                "false", "false", "false", "-",
            ],
        );
        property(
            source,
            "returnType",
            &[
                "-",
                "Task",
                "Foo",
                "-",
                "-",
                "-",
                "Dictionary",
                "-",
                "Foo",
                "-",
                "Foo",
                "-",
                "-",
            ],
        );
    }

    #[test]
    fn structures_visit_all_their_members() {
        check(
            r#"Structure A
  Implements IA, IB
  Sub Dropped()
    Dropped(1)
  End Sub
End Structure
Structure B
  Sub Dropped(Optional x As Integer = One(1))
    Two()
  End Sub
  Sub Lost()
    Dropped(2)
  End Sub
End Structure
Structure Dropped
End Structure
Structure D
  Class E
    Sub F()
      Three()
    End Sub
  End Class
  Class Dropped
  End Class
End Structure
Structure G
  Public H As Integer = Four(1)
End Structure"#,
            &[
                "struct A 1 0",
                "method A::Dropped 3 2",
                "struct B 7 0",
                "method B::Dropped 8 2",
                "method B::Lost 11 2",
                "struct Dropped 15 0",
                "struct D 17 0",
                "class D::E 18 2",
                "method D::E::F 19 4",
                "class D::Dropped 23 2",
                "struct G 26 0",
                "field G::H 27 9",
            ],
            &[
                "A implements IA 2 13",
                "A implements IB 2 17",
                "A::Dropped calls Dropped 4 4",
                "B::Dropped calls One 8 38",
                "B::Dropped calls Two 9 4",
                "B::Lost calls Dropped 12 4",
                "D::E::F calls Three 20 6",
            ],
        );
    }

    #[test]
    fn attributes_of_a_result_are_blanked() {
        let source = "Function F() As <MarshalAs(UnmanagedType.Bool)> Boolean\nEnd Function\n";
        let mended = mend(source);
        assert_eq!(mended.len(), source.len());
        assert_eq!(mended.find("Boolean"), source.find("Boolean"));
        assert!(!mended.contains("MarshalAs"));
        assert_eq!(mend("Dim a As Integer\n"), "Dim a As Integer\n");
    }

    #[test]
    fn calls_keep_plain_receivers() {
        check(
            r#"Class C
  Sub Go(Optional d As Integer = Dflt(1))
    Foo()
    Foo(1)
    a.Bar(1)
    a.b.Baz(1)
    Me.One(1)
    mybase.Two(2)
    MyClass.Three()
    F(1)(2)
    F().G(H(1))
    (x).I(1)
    items.OfType(Of Panel)
    Make(Of Integer)(3)
    x?.Safe(1)
    With o
      .Dropped(1)
    End With
    Call Named(1)
    AddHandler a.Click, AddressOf OnClick
    Dim f = Sub(q) Inner(q)
    Dim s = $"a {Interp(1)} b"
    If Cond(1) Then Yes() Else No()
    Await RunAsync()
    [Stop](1)
    Dim q = From y In L(1)
            Where W(y)
            Select S(y)
  End Sub
  Sub New(x As Integer)
    MyBase.New(Dropped)
    Late(1)
  End Sub
End Class"#,
            &["class C 1 0", "method C::Go 2 2", "method C::New 30 2"],
            &[
                "C::Go calls Dflt 2 33",
                "C::Go calls Foo 3 4",
                "C::Go calls Foo 4 4",
                "C::Go calls a.Bar 5 4",
                "C::Go calls Baz 6 4",
                "C::Go calls One 7 4",
                "C::Go calls Two 8 4",
                "C::Go calls Three 9 4",
                "C::Go calls F 10 4",
                "C::Go calls G 11 4",
                "C::Go calls F 11 4",
                "C::Go calls H 11 10",
                "C::Go calls I 12 4",
                "C::Go calls items.OfType 13 4",
                "C::Go calls Make 14 4",
                "C::Go calls x.Safe 15 4",
                "C::Go calls Named 19 9",
                "C::Go calls Inner 21 19",
                "C::Go calls Interp 22 17",
                "C::Go calls Cond 23 7",
                "C::Go calls Yes 23 20",
                "C::Go calls No 23 31",
                "C::Go calls RunAsync 24 10",
                "C::Go calls [Stop] 25 4",
                "C::Go calls L 26 22",
                "C::Go calls W 27 18",
                "C::Go calls S 28 19",
                "C::New calls Late 32 4",
            ],
        );
    }

    #[test]
    fn instantiations_strip_namespaces_and_type_arguments() {
        check(
            r#"Class C
  Sub Go()
    Dim a = New Foo
    Dim b = New Foo(1)
    Dim c = New N.M.Foo
    Dim d As New List(Of String)
    Dim e As New Dictionary(Of String, N.V)(3)
    Dim f = New Byte(10) {}
    Dim g = New Byte(10)
    Dim h = New Foo(3) {New Bar(1), New Bar}
    Dim i = New Foo With {.A = Mk(2)}
    Dim j = New With {.A = Mk(3)}
    Dim k = New List(Of Foo) From {New Foo(1)}
    Dim l = New Object()
    Dim m = New Global.Z.Y(1)
  End Sub
End Class"#,
            &["class C 1 0", "method C::Go 2 2"],
            &[
                "C::Go instantiates Foo 3 12",
                "C::Go instantiates Foo 4 12",
                "C::Go instantiates N 5 12",
                "C::Go instantiates List 6 13",
                "C::Go instantiates Dictionary 7 13",
                "C::Go instantiates Bar 10 24",
                "C::Go instantiates Bar 10 36",
                "C::Go instantiates Foo 11 12",
                "C::Go calls Mk 11 31",
                "C::Go calls Mk 12 27",
                "C::Go instantiates List 13 12",
                "C::Go instantiates Foo 13 35",
                "C::Go instantiates Object 14 12",
                "C::Go instantiates Y 15 12",
            ],
        );
    }

    #[test]
    fn the_first_namespace_contains_the_file() {
        let source = r#"Imports System
Imports A = B.C ' why
Imports L = List(Of Integer)
Imports Global.X.Y
Namespace One.Two
  Namespace Three
    Class C
    End Class
  End Namespace
End Namespace
Namespace Four
  Class D
  End Class
End Namespace"#;
        check(
            source,
            &[
                "namespace One.Two 5 0",
                "import One.Two::System 1 0",
                "import One.Two::B.C 2 0",
                "import One.Two::L 3 0",
                "import One.Two::Global.X.Y 4 0",
                "class One.Two::C 7 4",
                "class One.Two::D 12 2",
            ],
            &[
                "One.Two imports System 1 0",
                "One.Two imports B.C 2 0",
                "One.Two imports L 3 0",
                "One.Two imports Global.X.Y 4 0",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "Imports System",
                "Imports A = B.C ' why",
                "Imports L = List(Of Integer)",
                "Imports Global.X.Y",
                "-",
                "-",
            ],
        );
    }

    #[test]
    fn scripts_declare_variables_and_call() {
        let source = r#"Foo(1)
If F(1) Then
  ' doc
  Dim x = Skipped(1), y As New Skipped
End If"#;
        check(
            source,
            &["variable x 4 6", "variable y 4 22"],
            &["file calls Foo 1 0", "file calls F 2 3"],
        );
        property(source, "docstring", &["' doc", "' doc"]);
        property(source, "isExported", &["false", "false"]);
    }

    #[test]
    fn docstrings_join_the_comments_before_a_declaration() {
        let source = r#"' lead
' two
Class A
  ' field
  Dim a As Integer ' trail
  ' event
  Event B()
  Sub C()
  End Sub
End Class
''' <summary>x</summary>
Delegate Sub D()
Class E
  Sub F()
    G()
  End Sub

  ' gap
  Sub H()
  End Sub
  ''' <summary>
  ''' three
  ''' </summary>
  <Attr>
  Sub I()
  End Sub
End Class
REM rem
Interface J
End Interface"#;
        check(
            source,
            &[
                "class A 2 5",
                "field A::a 5 6",
                "field A::B 7 2",
                "method A::C 8 2",
                "type_alias D 12 0",
                "class E 13 0",
                "method E::F 14 2",
                "method E::H 19 2",
                "method E::I 24 2",
                "interface J 29 0",
            ],
            &["E::F calls G 15 4"],
        );
        property(
            source,
            "docstring",
            &[
                "' lead\n' two",
                "' field",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
                "-",
            ],
        );
    }

    #[test]
    fn files_may_lack_a_final_newline_or_be_empty() {
        check("", &[], &[]);
        check(
            r#"Class T
 Sub G()
  L(1)
 End Sub
End Class"#,
            &["class T 1 0", "method T::G 2 1"],
            &["T::G calls L 3 2"],
        );
        let source = "Class T\n Sub G()\n  L(1)\n End Sub\nEnd Class";
        let terminated = format!("{source}\n");
        assert_eq!(run("m/U.vb", source), run("m/U.vb", &terminated));
        assert_eq!(run("m/U.vb", source)["nodes"][0]["endLine"], 6);
    }

    #[test]
    fn long_expressions_do_not_overflow_the_stack() {
        let sum = vec!["F(1)"; 20_000].join(" + ");
        let source = format!("Class C\nSub A()\nx = {sum}\nEnd Sub\nEnd Class");
        let result = run("m/U.vb", &source);
        assert_eq!(list(&result, "unresolvedReferences").len(), 20_000);
    }
}
