// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/pascal.ts, together with the parts
//! of SpannerCG's src/extraction/tree-sitter.ts and function-ref.ts that drive it. DFM and
//! FMX forms are handled by `crate::forms`.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns count
//! UTF-16 code units. All walks use explicit stacks, so deeply nested
//! expressions cannot overflow ours.
//!
//! Behaviour kept from the reference:
//! - A unit is declared but opens no scope, so its symbols belong to the file.
//! - Only the first name of `A, B: Integer` is declared.
//! - Routines nested in a routine, `asm` bodies and class helper members are
//!   not visited.
//! - A bare `Foo;` is not a call. A bare `Foo.Bar;` is one in routine and
//!   `begin` blocks, but not directly in an `initialization` section.

use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

/// Most nodes visited by one scan for constant reads or shadowing.
const VALUE_SCAN_LIMIT: usize = 20_000;

/// Identifiers that never name a routine used as a value.
const NOT_ROUTINES: [&str; 12] = [
    "this",
    "self",
    "super",
    "null",
    "nil",
    "true",
    "false",
    "undefined",
    "new",
    "NULL",
    "nullptr",
    "None",
];

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

/// First named child of a kind.
fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(node).into_iter().find(|c| c.kind() == kind)
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// A character of JavaScript's `\w`.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Drop one optional whitespace character.
fn skip_space(text: &str) -> &str {
    text.strip_prefix(is_space).unwrap_or(text)
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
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

/// Comment text without its markers. The reference applies the line markers
/// of every language, so `--`, `#` and `%` at a line start go too.
fn clean_comment(comment: &str) -> String {
    let mut text = trim(comment);
    for (open, close) in [("(*", "*)"), ("{", "}")] {
        if let Some(inner) = text.strip_prefix(open) {
            text = inner.strip_suffix(close).unwrap_or(inner);
            break;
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

/// Delphi names classes `TFoo` and interfaces `IFoo`. Only chains that start
/// with such a name keep their receiver.
fn is_type_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    matches!(bytes, [b'T' | b'I', second, ..] if second.is_ascii_uppercase())
}

/// The name that code uses for an imported unit, its last dotted part.
fn imported_name(unit: &str) -> Option<&str> {
    let plain = |c: char| is_word(c) || c == '$';
    let starts = |t: &str| t.starts_with(|c: char| plain(c) && !c.is_ascii_digit());
    let last = unit.rsplit('.').next()?;
    (starts(unit) && starts(last) && unit.chars().all(|c| plain(c) || c == '.')).then_some(last)
}

/// The identifier an assignment target ends with, or empty.
fn last_name(target: &str) -> &str {
    let target = target.trim_end_matches(is_space);
    let head = target.trim_end_matches(|c: char| is_word(c) || c == '$');
    target[head.len()..].trim_start_matches(|c: char| c.is_ascii_digit())
}

/// The environment switch that the TypeScript extractor and the kernel obey.
fn value_references_enabled() -> bool {
    std::env::var("SPANNERCG_VALUE_REFS")
        .or_else(|_| std::env::var("CODEGRAPH_VALUE_REFS"))
        .as_deref()
        != Ok("0")
}

#[derive(Clone)]
struct Scope {
    id: String,
    /// Qualified name followed by `::`, or empty for the file.
    prefix: String,
    /// Visibility of the closest section, which nested types inherit.
    visibility: Option<&'static str>,
}

impl Scope {
    fn is_file(&self) -> bool {
        self.id.starts_with("file:")
    }
}

/// Properties that only some symbols have.
#[derive(Default)]
struct Extra {
    docstring: Option<String>,
    signature: Option<String>,
    visibility: Option<&'static str>,
    exported: Option<bool>,
    is_static: Option<bool>,
    return_type: Option<String>,
}

/// A pending step. The last one pushed runs first.
enum Work<'t> {
    /// Visit a declaration, or an expression outside any block.
    Visit(Node<'t>),
    /// Visit part of a block. The flag marks a direct child of a statement.
    Body(Node<'t>, bool),
    /// Record a call with parentheses, then visit its arguments.
    Call(Node<'t>),
    /// Record a call without parentheses, such as `Foo.Bar;`.
    Dotted(Node<'t>),
    /// Collect routines passed or assigned as values.
    Values(Node<'t>),
    /// Reference a called name.
    Called(Node<'t>, String),
    /// Close the innermost scope.
    Leave,
}

/// A symbol whose syntax may read constants.
struct Reader<'t> {
    id: String,
    name: String,
    node: Node<'t>,
}

/// A name used as a value. It counts only if it turns out to be a routine.
struct Candidate<'t> {
    from: String,
    node: Node<'t>,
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
    /// IDs of routines by lower-case name, built at the first implementation.
    routines: Option<HashMap<String, String>>,
    candidates: Vec<Candidate<'t>>,
    readers: Vec<Reader<'t>>,
    /// Shared constants by name, with the ID of the last and their number.
    constants: HashMap<&'a str, (String, usize)>,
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
    fn declare(
        &mut self,
        kind: &str,
        name: &'a str,
        node: Node<'t>,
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
        let scope = self.scope().clone();
        let qualified = format!("{}{name}", scope.prefix);
        self.edges
            .push(json!({"source": scope.id, "target": id, "kind": "contains"}));
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "pascal", "updatedAt": self.now,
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
        if let Some(return_type) = extra.return_type {
            value["returnType"] = return_type.into();
        }
        self.nodes.push(value);

        // Short or all-lower-case names collide with locals too often, and
        // the reference does not track constants of interfaces.
        if kind == "constant"
            && name.encode_utf16().count() >= 3
            && name.contains(|c: char| c.is_ascii_uppercase() || c == '_')
            && !scope.id.starts_with("interface:")
        {
            let entry = self.constants.entry(name).or_default();
            entry.0.clone_from(&id);
            entry.1 += 1;
        }
        if matches!(kind, "function" | "method" | "constant" | "variable") {
            self.readers.push(Reader {
                id: id.clone(),
                name: name.to_string(),
                node,
            });
        }
        Some(Scope {
            id,
            prefix: format!("{qualified}::"),
            visibility: scope.visibility,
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

    fn visit_body(&mut self, node: Node<'t>) {
        let in_statement = node.kind() == "statement";
        let children = named(node).into_iter().rev();
        self.work
            .extend(children.map(|c| Work::Body(c, in_statement)));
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

    /// Parameters as written, then the return type. An operator's return type
    /// is missing because the grammar gives it another shape.
    fn signature(&self, node: Node<'_>) -> Option<String> {
        let args = node.child_by_field_name("args");
        let mut signature = args.map_or("", |args| self.text(args)).to_string();
        if let Some(result) = child(node, "typeref") {
            signature.push_str(": ");
            signature.push_str(self.text(result));
        }
        (!signature.is_empty()).then_some(signature)
    }

    /// The return type when it is a plain name.
    fn return_type(&self, node: Node<'_>) -> Option<String> {
        let result = child(node, "typeref")?;
        let name = trim(self.text(child(result, "identifier").unwrap_or(result)));
        (name.starts_with(|c: char| is_word(c) && !c.is_ascii_digit()) && name.chars().all(is_word))
            .then(|| name.to_string())
    }

    /// Declare a routine heading. Its body, if any, belongs to a `defProc`.
    fn routine(&mut self, node: Node<'t>) {
        let in_type = !self.scope().is_file();
        let is_static = node
            .children(&mut node.walk())
            .any(|child| child.kind() == "kClass");
        let extra = Extra {
            docstring: self.docstring(node),
            signature: self.signature(node),
            visibility: self.scope().visibility,
            exported: (!in_type).then_some(false),
            is_static: Some(is_static),
            return_type: self.return_type(node),
        };
        let kind = if in_type { "method" } else { "function" };
        self.declare(kind, self.name(node), node, extra);
    }

    /// Declare a named type. The declaration holds the name, its child decides
    /// the kind. A helper counts as an alias and its members are not visited.
    fn named_type(&mut self, node: Node<'t>) {
        let name = self.name(node);
        if let Some(class) = child(node, "declClass") {
            let Some(scope) = self.declare("class", name, node, Extra::default()) else {
                return;
            };
            let bases = named(class).into_iter().filter(|c| c.kind() == "typeref");
            for (at, base) in bases.enumerate() {
                let kind = if at == 0 { "extends" } else { "implements" };
                self.reference(&scope.id, self.text(base), kind, base);
            }
            self.within(scope, |this| this.visit_children(class));
        } else if let Some(interface) = child(node, "declIntf") {
            // The parent interface is not referenced.
            if let Some(scope) = self.declare("interface", name, node, Extra::default()) {
                self.within(scope, |this| this.visit_children(interface));
            }
        } else if let Some(values) = child(node, "type").and_then(|t| child(t, "declEnum")) {
            let Some(scope) = self.declare("enum", name, node, Extra::default()) else {
                return;
            };
            self.scopes.push(scope);
            for value in named(values) {
                if value.kind() == "declEnumValue" {
                    self.declare("enum_member", self.name(value), value, Extra::default());
                }
            }
            self.scopes.pop();
        } else {
            self.declare("type_alias", name, node, Extra::default());
        }
    }

    /// Declare and reference each unit of a `uses` clause.
    fn uses(&mut self, node: Node<'t>) {
        let signature = trim(self.text(node));
        let from = self.scope().id.clone();
        for unit in named(node) {
            if unit.kind() == "moduleName" {
                let extra = Extra {
                    signature: Some(signature.to_string()),
                    ..Extra::default()
                };
                self.declare("import", self.text(unit), unit, extra);
                self.reference(&from, self.text(unit), "imports", unit);
            }
        }
    }

    fn constant(&mut self, node: Node<'t>) {
        let extra = Extra {
            signature: child(node, "defaultValue").map(|v| self.text(v).to_string()),
            ..Extra::default()
        };
        self.declare("constant", self.name(node), node, extra);
    }

    /// Index the routines declared so far. The last overload owns a qualified
    /// name, the first routine owns a short one.
    fn index_routines(&self) -> HashMap<String, String> {
        let mut index = HashMap::new();
        for node in &self.nodes {
            let field = |key: &str| node[key].as_str().unwrap_or("");
            let kind = field("kind");
            if !matches!(kind, "function" | "method") {
                continue;
            }
            let id = field("id").to_string();
            index
                .entry(field("name").to_lowercase())
                .or_insert_with(|| id.clone());
            if kind == "method" {
                let parts: Vec<_> = field("qualifiedName").split("::").collect();
                for start in 0..parts.len() - 1 {
                    index.insert(parts[start..].join(".").to_lowercase(), id.clone());
                }
            }
        }
        index
    }

    /// Visit a routine's body on behalf of its declaration. A free routine
    /// without one is declared here. Declarations that follow the first
    /// implementation are not found, so such a routine is declared twice.
    fn implementation(&mut self, node: Node<'t>) {
        let Some(heading) = child(node, "declProc") else {
            return;
        };
        let name = trim(self.name(heading));
        if name.is_empty() {
            return;
        }
        let index = match self.routines.take() {
            Some(index) => index,
            None => self.index_routines(),
        };
        let key = name.to_lowercase();
        let short = key.rsplit('.').next().unwrap_or(&key);
        let mut owner = index.get(&key).or_else(|| index.get(short)).cloned();
        self.routines = Some(index);
        if owner.is_none() && !name.contains('.') {
            let extra = Extra {
                signature: self.signature(heading),
                visibility: self.scope().visibility,
                ..Extra::default()
            };
            owner = self
                .declare("function", name, heading, extra)
                .map(|scope| scope.id);
            if let (Some(index), Some(id)) = (&mut self.routines, &owner) {
                index.insert(key, id.clone());
            }
        }
        if let Some(block) = child(node, "block") {
            let mut scope = self.scope().clone();
            scope.id = owner.unwrap_or(scope.id);
            self.within(scope, |this| this.visit_body(block));
        }
    }

    /// Declare what a node declares and queue what it contains.
    fn visit(&mut self, node: Node<'t>) {
        match node.kind() {
            "unit" | "program" | "library" => {
                if let Some(name) = child(node, "moduleName") {
                    self.declare("module", self.text(name), node, Extra::default());
                }
                self.visit_children(node);
            }
            "declType" => self.named_type(node),
            "declUses" => self.uses(node),
            "declConsts" => {
                for constant in named(node) {
                    if constant.kind() == "declConst" {
                        self.constant(constant);
                    }
                }
            }
            "declConst" => self.constant(node),
            "declVars" => {
                for variable in named(node) {
                    if variable.kind() == "declVar" {
                        let name = self.name(variable);
                        self.declare("variable", name, variable, Extra::default());
                    }
                }
            }
            "defProc" => self.implementation(node),
            "declProc" => self.routine(node),
            kind @ ("declProp" | "declField") => {
                let extra = Extra {
                    visibility: self.scope().visibility,
                    ..Extra::default()
                };
                let kind = match kind {
                    "declProp" => "property",
                    _ => "field",
                };
                self.declare(kind, self.name(node), node, extra);
            }
            "declSection" => {
                let visibility =
                    node.children(&mut node.walk())
                        .find_map(|child| match child.kind() {
                            "kPublic" | "kPublished" => Some("public"),
                            "kPrivate" => Some("private"),
                            "kProtected" => Some("protected"),
                            _ => None,
                        });
                let mut scope = self.scope().clone();
                scope.visibility = visibility.or(scope.visibility);
                self.within(scope, |this| this.visit_children(node));
            }
            "exprCall" => self.call(node),
            "block" => self.visit_body(node),
            // An enumeration without a name, in a parameter's type.
            "declEnum" => {}
            _ => {
                self.values(node);
                self.visit_children(node);
            }
        }
    }

    /// Visit part of a block. A dotted name on its own is a call, since
    /// reading a field there would do nothing. Elsewhere it may be a read.
    fn body(&mut self, node: Node<'t>, in_statement: bool) {
        self.values(node);
        match node.kind() {
            "exprCall" => {
                if let Some(args) = child(node, "exprArgs") {
                    self.work.push(Work::Values(args));
                }
                self.call(node);
            }
            "exprDot" if in_statement => self.dotted(node),
            "exprDot" => {
                let calls = named(node).into_iter().rev();
                let calls = calls.filter(|c| c.kind() == "exprCall");
                self.work.extend(calls.map(Work::Call));
            }
            _ => self.visit_body(node),
        }
    }

    /// Identifiers directly in a dotted expression, joined by dots. Receivers
    /// that are not identifiers are left out.
    fn dotted_name(&self, node: Node<'_>) -> String {
        let parts = named(node).into_iter();
        let parts = parts.filter(|c| c.kind() == "identifier");
        parts.map(|c| self.text(c)).collect::<Vec<_>>().join(".")
    }

    /// The method that a dotted expression ends with, or empty.
    fn method(&self, node: Node<'_>) -> &'a str {
        let last = named(node).into_iter().rfind(|c| c.kind() == "identifier");
        last.map_or("", |last| self.text(last))
    }

    /// Record `Foo(...)` or `Foo.Bar(...)` and queue its arguments. A factory
    /// chain is recorded as `TFoo.Get().Bar`, so that resolution can use what
    /// `TFoo.Get` returns. The factory call itself is not recorded here.
    fn call(&mut self, node: Node<'t>) {
        let Some(callee) = node.named_child(0) else {
            return;
        };
        let name = match callee.kind() {
            "identifier" => self.text(callee).to_string(),
            "exprDot" => {
                let method = self.method(callee);
                match child(callee, "exprCall") {
                    Some(inner) if !method.is_empty() && method.chars().all(is_word) => {
                        let inner = inner.named_child(0);
                        let factory = match inner.map(|n| (n.kind(), n)) {
                            Some(("exprDot", inner)) => self.dotted_name(inner),
                            Some(("identifier", inner)) => self.text(inner).to_string(),
                            _ => String::new(),
                        };
                        if is_type_name(&factory) {
                            format!("{factory}().{method}")
                        } else {
                            method.to_string()
                        }
                    }
                    _ => self.dotted_name(callee),
                }
            }
            _ => String::new(),
        };
        let from = self.scope().id.clone();
        self.reference(&from, &name, "calls", node);
        if let Some(args) = child(node, "exprArgs") {
            self.visit_body(args);
        }
    }

    /// Record `Foo.Bar;`. Unlike in `call`, the factory call of a chain is
    /// recorded too, before the chain.
    fn dotted(&mut self, node: Node<'t>) {
        let method = self.method(node);
        if method.is_empty() {
            return;
        }
        let receiver = node
            .named_child(0)
            .filter(|r| matches!(r.kind(), "exprDot" | "exprCall"));
        let Some(receiver) = receiver.filter(|_| method.chars().all(is_word)) else {
            let name = self.dotted_name(node);
            self.work.push(Work::Called(node, name));
            return;
        };
        let is_call = receiver.kind() == "exprCall";
        let inner = match is_call {
            true => receiver.named_child(0),
            false => Some(receiver),
        };
        let factory = inner.map_or(String::new(), |inner| match inner.kind() {
            "identifier" => self.text(inner).to_string(),
            _ => self.dotted_name(inner),
        });
        if is_type_name(&factory) {
            let name = format!("{factory}().{method}");
            self.work.push(Work::Called(node, name));
            self.work.push(match is_call {
                true => Work::Call(receiver),
                false => Work::Dotted(receiver),
            });
        } else {
            self.work.push(Work::Called(node, method.to_string()));
        }
    }

    /// Collect names passed as arguments or assigned, such as `OnClick := Go`.
    fn values(&mut self, node: Node<'t>) {
        let values = match node.kind() {
            "exprArgs" => named(node),
            "assignment" => {
                let Some(value) = node.child_by_field_name("rhs") else {
                    return;
                };
                // `Self.Name := Name` stores a parameter.
                let target = node.child_by_field_name("lhs");
                let target = target.map_or("", |target| last_name(self.text(target)));
                if !target.is_empty() && target == trim(self.text(value)) {
                    return;
                }
                vec![value]
            }
            _ => return,
        };
        for value in values {
            // `@Go` names a routine, and the reference looks through every
            // other unary operator as well, four levels deep.
            let mut value = Some(value);
            for _ in 0..4 {
                value = value.and_then(|v| match v.kind() {
                    "exprUnary" => v.child_by_field_name("operand"),
                    _ => Some(v),
                });
            }
            let Some(value) = value.filter(|v| v.kind() == "identifier") else {
                continue;
            };
            if !NOT_ROUTINES.contains(&self.text(value)) {
                let from = self.scope().id.clone();
                self.candidates.push(Candidate { from, node: value });
            }
        }
    }

    /// Reference the collected names that are routines of this file or
    /// imported units, once per scope.
    fn flush_values(&mut self) {
        let candidates = std::mem::take(&mut self.candidates);
        if candidates.is_empty() {
            return;
        }
        let known: HashSet<String> = {
            let routines = self.nodes.iter().filter_map(|n| {
                matches!(n["kind"].as_str(), Some("function" | "method"))
                    .then(|| n["name"].as_str())
                    .flatten()
            });
            let imports = self.refs.iter().filter_map(|r| {
                (r["referenceKind"] == "imports")
                    .then(|| imported_name(r["referenceName"].as_str()?))
                    .flatten()
            });
            routines.chain(imports).map(str::to_string).collect()
        };
        let mut seen = HashSet::new();
        for Candidate { from, node } in candidates {
            let name = self.text(node);
            if known.contains(name) && seen.insert((from.clone(), name)) {
                self.reference(&from, name, "function_ref", node);
            }
        }
    }

    /// Forget constants that are also declared or assigned elsewhere, since a
    /// read may then mean the other one.
    fn drop_shadowed(&mut self, root: Node<'t>) {
        let mut found: HashMap<&'a str, usize> = HashMap::new();
        let mut stack = vec![root];
        let mut visited = 0;
        while let Some(node) = stack.pop().filter(|_| visited < VALUE_SCAN_LIMIT) {
            visited += 1;
            let names: Vec<_> = match node.kind() {
                "declConst" | "declVar" => node.child_by_field_name("name").into_iter().collect(),
                // Assignments count because the reference shares this scan
                // with Python, where they declare.
                "assignment" => match node.named_child(0) {
                    Some(target) if target.kind() == "identifier" => vec![target],
                    Some(target) => named(target),
                    None => Vec::new(),
                },
                _ => Vec::new(),
            };
            for name in names {
                if name.kind() == "identifier" {
                    *found.entry(self.text(name)).or_default() += 1;
                }
            }
            stack.extend(named(node));
        }
        self.constants
            .retain(|name, (_, declared)| found.get(name).is_none_or(|found| *found <= *declared));
    }

    /// Link each symbol to the constants of this file that it reads. Names are
    /// compared with their case, unlike in Pascal.
    fn flush_reads(&mut self, root: Node<'t>) {
        if self.constants.is_empty() || !value_references_enabled() {
            return;
        }
        self.drop_shadowed(root);
        if self.constants.is_empty() {
            return;
        }
        for reader in &self.readers {
            let mut stack = vec![reader.node];
            // A routine's body follows its heading. Local declarations in
            // between hide it, as in the reference.
            let next = reader.node.next_named_sibling();
            stack.extend(next.filter(|next| next.kind() == "block"));
            let mut seen = HashSet::new();
            let mut visited = 0;
            while let Some(node) = stack.pop().filter(|_| visited < VALUE_SCAN_LIMIT) {
                visited += 1;
                if node.kind() == "identifier" {
                    let name = self.text(node);
                    if let Some((target, _)) = self.constants.get(name) {
                        if *target != reader.id && name != reader.name && seen.insert(target) {
                            self.edges.push(json!({
                                "source": reader.id, "target": target,
                                "kind": "references", "metadata": {"valueRef": true},
                            }));
                        }
                    }
                }
                stack.extend(named(node));
            }
        }
    }

    fn run(&mut self, root: Node<'t>) {
        self.work.push(Work::Visit(root));
        while let Some(work) = self.work.pop() {
            match work {
                Work::Visit(node) => self.visit(node),
                Work::Body(node, in_statement) => self.body(node, in_statement),
                Work::Call(node) => self.call(node),
                Work::Dotted(node) => self.dotted(node),
                Work::Values(node) => self.values(node),
                Work::Called(node, name) => {
                    let from = self.scope().id.clone();
                    self.reference(&from, &name, "calls", node);
                }
                Work::Leave => {
                    self.scopes.pop();
                }
            }
        }
        self.flush_values();
        self.flush_reads(root);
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
        "filePath": path, "language": "pascal", "updatedAt": now,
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
        scopes: vec![Scope {
            id: file_id,
            prefix: String::new(),
            visibility: None,
        }],
        work: Vec::new(),
        routines: None,
        candidates: Vec::new(),
        readers: Vec::new(),
        constants: HashMap::new(),
    };
    extractor.run(root);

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
        let mut result = crate::extract(path, "pascal", source).unwrap();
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
        let result = run("m/U.pas", source);
        let nodes = list(&result, "nodes");
        let edges = list(&result, "edges").iter();
        let edges: Vec<_> = edges.filter(|e| e["kind"] == "contains").collect();
        assert_eq!(edges.len() + 1, nodes.len(), "{source}");
        let found: Vec<_> = nodes[1..]
            .iter()
            .zip(edges)
            .map(|(n, e)| {
                assert_eq!(n["id"], e["target"]);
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
        let result = run("m/U.pas", source);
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

    /// Assert, in order, `reader constant` for each constant read.
    fn reads(source: &str, expected: &[&str]) {
        let result = run("m/U.pas", source);
        let found: Vec<_> = list(&result, "edges")
            .iter()
            .filter(|e| e["kind"] != "contains")
            .map(|e| {
                assert_eq!(e["kind"], "references");
                assert_eq!(e["metadata"], json!({"valueRef": true}));
                let (from, to) = (&e["source"], &e["target"]);
                format!("{} {}", owner(&result, from), owner(&result, to))
            })
            .collect();
        assert_eq!(found, expected, "{source}");
    }

    #[test]
    fn exact_shape_ids_and_utf16_columns() {
        let file = "file:m/U.pas";
        let module = "module:cc587ba133cd2fa4af63ab5b0f3eb690";
        let class = "class:22a8a82a9804ab2c99838c7873035d67";
        let method = "method:916a7986338d2b1a483cbd8e16c4eb32";
        assert_eq!(
            run(
                "m/U.pas",
                "unit U; { \u{1F600} } interface\r\ntype\r\n  { \u{E9} } TA = class\r\n  private\r\n    { \u{1F600} } function F(a: Byte): TB; { x }\r\n  end;\r\nimplementation\r\nfunction TA.F(a: Byte): TB;\r\nbegin { \u{1F600} } G('\u{1F600}'); H(1) end;\r\nend.\r\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "U.pas", "qualifiedName": "m/U.pas",
                    "filePath": "m/U.pas", "language": "pascal", "isExported": false,
                    "startLine": 1, "endLine": 11, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": module, "kind": "module", "name": "U", "qualifiedName": "U",
                    "filePath": "m/U.pas", "language": "pascal",
                    "startLine": 1, "endLine": 10, "startColumn": 0, "endColumn": 4,
                }, {
                    "id": class, "kind": "class", "name": "TA", "qualifiedName": "TA",
                    "filePath": "m/U.pas", "language": "pascal",
                    "startLine": 3, "endLine": 6, "startColumn": 8, "endColumn": 6,
                }, {
                    "id": method, "kind": "method", "name": "F", "qualifiedName": "TA::F",
                    "filePath": "m/U.pas", "language": "pascal",
                    "startLine": 5, "endLine": 5, "startColumn": 11, "endColumn": 35,
                    "docstring": "\u{1F600}", "signature": "(a: Byte): TB",
                    "visibility": "private", "isStatic": false, "returnType": "TB",
                }],
                "edges": [
                    {"source": file, "target": module, "kind": "contains"},
                    {"source": file, "target": class, "kind": "contains"},
                    {"source": class, "target": method, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": method, "referenceName": "G",
                    "referenceKind": "calls", "line": 9, "column": 13,
                }, {
                    "fromNodeId": method, "referenceName": "H",
                    "referenceKind": "calls", "line": 9, "column": 22,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn units_declare_types_members_and_values() {
        let source = r#"unit Shop.Core;
interface
uses SysUtils, Vcl.Forms;
type
  TKind = (kA, kB = 2);
  TName = string;
  TKindClass = class of TShop;
  TFwd = class;
  TProc = procedure(x: Integer) of object;
  IShop = interface(IInterface)
    ['{0}']
    procedure Open;
    property Name: string read GetName;
  end;
  TPoint = record
    X, Y: Integer;
    case b: Boolean of
      True: (R: Real);
  end;
  TList<T> = class(TBase<T>, IShop, IOther)
  type
    TItem = class
      V: T;
    end;
  const
    Limit = 5;
  class var
    Count: Integer;
  strict private
    FName: string;
  protected
    class function Make: TShop; static;
  public
    constructor Create(const AName: string);
    property Name: string read FName write FName;
  published
    type TIn = class Z: Integer; end;
  end;
  THelp = class helper for TShop
    procedure Extra;
  end;
const
  MaxItems: Integer = 10;
resourcestring
  Hello = 'hi';
var
  A, B: Integer;
threadvar
  C: Integer = 3;
function Free(a: Integer): TShop.TIn;
procedure Plain;
implementation
end."#;
        check(
            source,
            &[
                "module Shop.Core 1 0",
                "import SysUtils 3 5",
                "import Vcl.Forms 3 15",
                "enum TKind 5 2",
                "enum_member TKind::kA 5 11",
                "enum_member TKind::kB 5 15",
                "type_alias TName 6 2",
                "type_alias TKindClass 7 2",
                "class TFwd 8 2",
                "type_alias TProc 9 2",
                "interface IShop 10 2",
                "method IShop::Open 12 4",
                "property IShop::Name 13 4",
                "class TPoint 15 2",
                "field TPoint::X 16 4",
                "field TPoint::R 18 13",
                "class TList<T> 20 2",
                "class TList<T>::TItem 22 4",
                "field TList<T>::TItem::V 23 6",
                "constant TList<T>::Limit 26 4",
                "variable TList<T>::Count 28 4",
                "field TList<T>::FName 30 4",
                "method TList<T>::Make 32 4",
                "method TList<T>::Create 34 4",
                "property TList<T>::Name 35 4",
                "class TList<T>::TIn 37 9",
                "field TList<T>::TIn::Z 37 21",
                "type_alias THelp 39 2",
                "constant MaxItems 43 2",
                "constant Hello 45 2",
                "variable A 47 2",
                "variable C 49 2",
                "function Free 50 0",
                "function Plain 51 0",
            ],
            &[
                "file imports SysUtils 3 5",
                "file imports Vcl.Forms 3 15",
                "TList<T> extends TBase<T> 20 19",
                "TList<T> implements IShop 20 29",
                "TList<T> implements IOther 20 36",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "uses SysUtils, Vcl.Forms;",
                "uses SysUtils, Vcl.Forms;",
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
                "-",
                "-",
                "-",
                "-",
                "-",
                "= 5",
                "-",
                "-",
                ": TShop",
                "(const AName: string)",
                "-",
                "-",
                "-",
                "-",
                "= 10",
                "= 'hi'",
                "-",
                "-",
                "(a: Integer): TShop.TIn",
                "-",
            ],
        );
        property(
            source,
            "visibility",
            &[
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
                "private",
                "protected",
                "public",
                "public",
                "-",
                "public",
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
    fn headings_give_signatures_and_return_types() {
        let source = r#"unit U;
interface
type
  TA = class
    class function A: TB;
    function B(x: Byte): TList<T>;
    procedure C;
    procedure D();
    class operator Add(a, b: TA): TA;
    procedure I.E = F;
    function G: M.TB; virtual; abstract;
  end;
function H: TB;
implementation
end."#;
        check(
            source,
            &[
                "module U 1 0",
                "class TA 4 2",
                "method TA::A 5 4",
                "method TA::B 6 4",
                "method TA::C 7 4",
                "method TA::D 8 4",
                "method TA::Add 9 4",
                "method TA::I.E 10 4",
                "method TA::G 11 4",
                "function H 13 0",
            ],
            &[],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "-",
                ": TB",
                "(x: Byte): TList<T>",
                "-",
                "()",
                "(a, b: TA)",
                "-",
                ": M.TB",
                ": TB",
            ],
        );
        property(
            source,
            "isStatic",
            &[
                "-", "-", "true", "false", "false", "false", "true", "false", "false", "false",
            ],
        );
        property(
            source,
            "returnType",
            &["-", "-", "TB", "-", "-", "-", "-", "-", "-", "TB"],
        );
        property(
            source,
            "isExported",
            &["-", "-", "-", "-", "-", "-", "-", "-", "-", "false"],
        );
    }

    #[test]
    fn implementations_call_on_behalf_of_their_declarations() {
        check(
            r#"unit U;
interface
type
  TA = class
    procedure Go;
    procedure Go(x: Integer);
  end;
  TB<T> = class
    procedure Go;
  end;
procedure Free;
implementation
uses Extra;
procedure ta.GO;
begin one; two(); a.three end;
procedure TB<T>.Go;
begin four() end;
procedure FREE;
  procedure Inner;
  begin skipped() end;
begin five() end;
procedure Local(x: Byte);
begin six() end;
procedure TX.Local;
begin seven() end;
procedure TX.Missing;
begin eight() end;
procedure Late; forward;
procedure Late;
begin nine() end;
procedure Raw; asm nop end;
initialization
  ten(); a.skipped; b := eleven();
finalization
  begin twelve(); a.thirteen; end;
end."#,
            &[
                "module U 1 0",
                "class TA 4 2",
                "method TA::Go 5 4",
                "method TA::Go 6 4",
                "class TB<T> 8 2",
                "method TB<T>::Go 9 4",
                "function Free 11 0",
                "import Extra 13 5",
                "function Local 22 0",
                "function Late 28 0",
                "function Late 29 0",
                "function Raw 31 0",
            ],
            &[
                "file imports Extra 13 5",
                "TA::Go calls two 15 11",
                "TA::Go calls a.three 15 18",
                "TB<T>::Go calls four 17 6",
                "Free calls five 21 6",
                "Local calls six 23 6",
                "Local calls seven 25 6",
                "file calls eight 27 6",
                "Late calls nine 30 6",
                "file calls ten 33 2",
                "file calls eleven 33 25",
                "file calls twelve 35 8",
                "file calls a.thirteen 35 18",
            ],
        );
    }

    #[test]
    fn overloads_share_the_last_declaration() {
        let result = run(
            "m/U.pas",
            r#"unit U;
interface
type
  TA = class
    procedure Go;
    procedure Go(x: Integer);
  end;
implementation
procedure TA.Go;
begin one() end;
procedure Go;
begin two() end;
end."#,
        );
        let from: Vec<_> = list(&result, "unresolvedReferences")
            .iter()
            .map(|r| {
                let mut nodes = list(&result, "nodes").iter();
                let owner = nodes.find(|n| n["id"] == r["fromNodeId"]);
                owner.unwrap()["startLine"].as_u64().unwrap()
            })
            .collect();
        assert_eq!(from, [6, 5]);
    }

    #[test]
    fn calls_keep_simple_receivers_and_factory_chains() {
        check(
            r#"program P;
begin
  Foo;
  Foo(A(1), B(C()));
  X.Y.Z(1);
  X.Y;
  X.Y.Z;
  TFoo.Get().Run(D());
  TFoo.Get(E()).Run;
  TFoo.Get.Run;
  TFoo.Get.Run.Again;
  TFoo(q).Run;
  Curve.X().Y();
  Self.X().Y;
  TFoo.Get().&End();
  Arr[F()](G());
  v := X.Y;
  v := H().W;
  if X.Q then X.R else inherited Create;
  for i := 0 to X.Count do J();
  try K() except on E: Err do L() end;
  w := procedure begin M() end;
end."#,
            &["module P 1 0"],
            &[
                "file calls Foo 4 2",
                "file calls A 4 6",
                "file calls B 4 12",
                "file calls C 4 14",
                "file calls Z 5 2",
                "file calls X.Y 6 2",
                "file calls Z 7 2",
                "file calls TFoo.Get().Run 8 2",
                "file calls D 8 17",
                "file calls TFoo.Get 9 2",
                "file calls E 9 11",
                "file calls TFoo.Get().Run 9 2",
                "file calls TFoo.Get 10 2",
                "file calls TFoo.Get().Run 10 2",
                "file calls Again 11 2",
                "file calls TFoo 12 2",
                "file calls TFoo().Run 12 2",
                "file calls Y 13 2",
                "file calls Y 14 2",
                "file calls &End 15 2",
                "file calls G 16 11",
                "file calls H 18 7",
                "file calls X.R 19 14",
                "file calls J 20 27",
                "file calls K 21 6",
                "file calls L 21 30",
                "file calls M 22 23",
            ],
        );
    }

    #[test]
    fn routines_used_as_values_are_referenced_once_per_scope() {
        check(
            r#"unit U;
interface
uses Vcl.Dialogs, Handlers;
type
  TA = class
    procedure Click;
    procedure Go;
  end;
procedure Cb;
implementation
procedure TA.Go;
begin
  OnClick := Click;
  X.Click := Click;
  OnA := @Cb;
  Reg(Cb, @Click, unknown, nil);
  Reg(Handlers, Dialogs, Vcl);
  Outer(Reg(Cb));
end;
procedure Stored;
begin X.Click := Click end;
procedure Four;
begin A := not not not not Cb end;
procedure Five;
begin A := not not not not not Cb end;
procedure Chain;
begin
  T.Reg(Cb).Run;
  v := T.Reg(Cb).Prop;
  arr[Cb] := 1;
end;
initialization
  Reg(Cb);
  OnClick := Cb;
end."#,
            &[
                "module U 1 0",
                "import Vcl.Dialogs 3 5",
                "import Handlers 3 18",
                "class TA 5 2",
                "method TA::Click 6 4",
                "method TA::Go 7 4",
                "function Cb 9 0",
                "function Stored 20 0",
                "function Four 22 0",
                "function Five 24 0",
                "function Chain 26 0",
            ],
            &[
                "file imports Vcl.Dialogs 3 5",
                "file imports Handlers 3 18",
                "TA::Go calls Reg 16 2",
                "TA::Go calls Reg 17 2",
                "TA::Go calls Outer 18 2",
                "TA::Go calls Reg 18 8",
                "Chain calls Run 28 2",
                "Chain calls T.Reg 29 7",
                "file calls Reg 33 2",
                "TA::Go function_ref Click 13 13",
                "TA::Go function_ref Cb 15 10",
                "TA::Go function_ref Handlers 17 6",
                "TA::Go function_ref Dialogs 17 16",
                "Four function_ref Cb 23 27",
                "Chain function_ref Cb 30 6",
                "file function_ref Cb 34 13",
            ],
        );
    }

    #[test]
    fn constants_are_linked_to_their_readers_unless_shadowed() {
        reads(
            r#"program P;
const
  MAX = 1;
  ab = 2;
  Cd = 3;
  low = 4;
  Shadow = 5;
  Assigned = 6;
  Member = 7;
  Twice = MAX + 1;
type
  TA = class
  const
    Inner = MAX;
  end;
  IA = interface
  const
    Hidden = 1;
  end;
var
  arr: array[0..MAX] of Integer;
procedure One(x: Integer = Inner);
begin a := MAX + MAX + Hidden + low + Cd + Shadow + Assigned + Member end;
procedure Two;
const Shadow = 1;
begin a := MAX end;
procedure Three;
begin Assigned := 1; x.Member := Twice; Twice[Inner] end;
begin end."#,
            &[
                "Twice MAX",
                "TA::Inner MAX",
                "arr MAX",
                "One MAX",
                "One TA::Inner",
                "Three TA::Inner",
                "Three Twice",
            ],
        );
    }

    #[test]
    fn docstrings_join_the_comments_before_a_routine() {
        property(
            r#"// one
(* two
 * three *)
{ four }
procedure A; forward; { trailing }
{$define X}
procedure B; forward;
{}
procedure C;
begin end;
// lone
const X = 1;
{ type }
type
  { t }
  T = class
    F: Integer;
    //
    procedure D;
    {** five }
    { six
      # seven }
    procedure E;
  end;"#,
            "docstring",
            &[
                "one\ntwo\nthree\nfour",
                "-",
                "-",
                "-",
                "-",
                "-",
                "",
                "* five\nsix\n      # seven",
            ],
        );
    }

    #[test]
    fn long_expressions_do_not_overflow_the_stack() {
        let sum = vec!["f(1)"; 20_000].join(" + ");
        let source = format!("procedure A; begin x := {sum} end;");
        let result = run("m/U.pas", &source);
        assert_eq!(list(&result, "unresolvedReferences").len(), 20_000);
    }

    #[test]
    fn empty_files_keep_a_file_node_and_malformed_files_defer() {
        check("", &[], &[]);
        check(
            "procedure A; begin B() end;",
            &["function A 1 0"],
            &["A calls B 1 19"],
        );
        let error = crate::extract("m/U.pas", "pascal", "unit U; interface type T = class(");
        assert!(error.unwrap_err().starts_with("defer:"));
    }
}
