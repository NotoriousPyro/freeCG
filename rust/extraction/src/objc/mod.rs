// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/objc.ts and function-ref.ts,
//! together with the parts of SpannerCG's src/extraction/tree-sitter.ts that drive them.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns count
//! UTF-16 code units. Walks use an explicit stack, so deeply nested
//! expressions cannot overflow ours.
//!
//! Behaviour kept from the reference:
//! - `@implementation` reuses the first class of that name in the file. A
//!   category interface is a second class with the same name.
//! - Members of a protocol have no symbol, nor do methods that are only
//!   declared in an interface.
//! - A file variable needs a plain declarator, so `int *p;` and `int a = 1;`
//!   have no symbol. Calls in the initializer of any file variable are lost.
//! - A struct field without a direct name, such as `Foo *x`, counts as an
//!   embedded `Foo`.
//! - An implementation is also scanned as a whole for functions used as
//!   values, so those can be referenced by the file as well as the method.
//! - A comment between methods is no docstring, because the grammar wraps
//!   each method in a node of its own.

use crate::trees::Fields;
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

const ANONYMOUS: &str = "<anonymous>";

/// How deep the scan for functions used as values goes.
const SCAN_DEPTH: usize = 12;

/// Words the grammar takes for a type name before the actual one.
const TYPE_QUALIFIERS: [&str; 22] = [
    "nonnull",
    "nullable",
    "null_unspecified",
    "null_resettable",
    "_Nonnull",
    "_Nullable",
    "_Null_unspecified",
    "__nonnull",
    "__nullable",
    "const",
    "volatile",
    "strong",
    "weak",
    "copy",
    "assign",
    "retain",
    "oneway",
    "__strong",
    "__weak",
    "__unsafe_unretained",
    "__autoreleasing",
    "__kindof",
];

/// Identifiers that never name a function.
const NOT_FUNCTIONS: [&str; 12] = [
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

fn field<'t>(node: Node<'t>, name: &'static str) -> Option<Node<'t>> {
    node.field(name)
}

/// First named child of one kind.
fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(node).into_iter().find(|child| child.kind() == kind)
}

/// The `body` field, else the first block. Methods have no such field.
fn body_of(node: Node<'_>) -> Option<Node<'_>> {
    field(node, "body").or_else(|| child_of_kind(node, "compound_statement"))
}

/// Whitespace as JavaScript's `trim` and `\s` define it.
fn is_space(c: char) -> bool {
    c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}')
}

fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// Whether a character belongs to JavaScript's `\w`.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether text is `[A-Z]\w*`, as class names are.
fn is_class_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_uppercase()) && text.chars().all(is_word)
}

/// Whether text is an identifier, which can contain `$`.
fn is_identifier(text: &str) -> bool {
    text.starts_with(|c: char| !c.is_ascii_digit()) && text.chars().all(|c| is_word(c) || c == '$')
}

/// The name an import brings in for functions used as values. For a header
/// next to the file, `Foo.h`, the reference takes the extension.
fn imported_name(import: &str) -> Option<&str> {
    if is_identifier(import) {
        return Some(import);
    }
    let (path, name) = import.rsplit_once(['.', '\\'])?;
    (path.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && path
            .chars()
            .all(|c| is_word(c) || matches!(c, '$' | '.' | '\\'))
        && is_identifier(name))
    .then_some(name)
}

/// The identifier that text ends with.
fn last_identifier(text: &str) -> &str {
    let text = trim(text);
    let start = text
        .trim_end_matches(|c: char| is_word(c) || c == '$')
        .len();
    text[start..].trim_start_matches(|c: char| c.is_ascii_digit())
}

/// Reduce a callee such as `(*block)` to its name.
fn unparenthesize(callee: &str) -> &str {
    let inner = callee
        .strip_prefix('(')
        .and_then(|text| text.strip_suffix(')'));
    let Some(inner) = inner.map(trim) else {
        return callee;
    };
    let name = trim(inner.strip_prefix('*').unwrap_or(inner));
    let is_name = name.starts_with(|c: char| is_word(c) && !c.is_ascii_digit())
        && name.chars().all(|c| is_word(c) || c == '.');
    match is_name {
        true => name,
        false => callee,
    }
}

/// Whether a value is a literal, whose methods are never project symbols.
fn is_literal(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "string_literal"
            | "concatenated_string"
            | "number_literal"
            | "char_literal"
            | "array_literal"
            | "true"
            | "false"
            | "null"
    )
}

/// Drop one optional whitespace character.
fn skip_space(text: &str) -> &str {
    text.strip_prefix(is_space).unwrap_or(text)
}

fn is_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Remove `marker` at every line start, like a JavaScript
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

#[derive(Clone)]
struct Scope {
    id: String,
    /// Qualified name followed by `::`, or empty for the file.
    prefix: String,
    /// Whether declarations here are members of a type. A protocol is none.
    is_type: bool,
}

/// Properties that only some symbols have.
#[derive(Default)]
struct Extra {
    docstring: Option<String>,
    signature: Option<String>,
    exported: Option<bool>,
    is_static: Option<bool>,
    return_type: Option<String>,
}

/// A function that may be used as a value.
struct Candidate<'a> {
    from: String,
    name: &'a str,
    line: usize,
    column: usize,
    /// Kept even if this file neither defines nor imports the name.
    ungated: bool,
}

/// A pending step. The last one pushed runs first.
enum Work<'t> {
    /// Visit a node outside any function.
    Visit(Node<'t>),
    /// Visit a node in a function, where methods, imports, aliases and
    /// variables have no symbol.
    Body(Node<'t>),
    /// Visit a child of an enumeration body.
    Member(Node<'t>),
    /// Look for functions used as values in all of a node.
    Scan(Node<'t>),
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
    /// ID of the first class of each name.
    classes: HashMap<String, String>,
    /// Names of all functions and methods.
    functions: HashSet<String>,
    imports: Vec<&'a str>,
    candidates: Vec<Candidate<'a>>,
    scopes: Vec<Scope>,
    work: Vec<Work<'t>>,
}

impl<'a, 't> Extractor<'a, 't> {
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

    fn scope(&self) -> &Scope {
        self.scopes.last().expect("the file scope is never closed")
    }

    fn reference(&mut self, from: &str, name: &str, kind: &str, at: Node<'_>) {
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
            "filePath": self.path, "language": "objc", "updatedAt": self.now,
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
        if let Some(is_static) = extra.is_static {
            value["isStatic"] = is_static.into();
        }
        if let Some(return_type) = extra.return_type {
            value["returnType"] = return_type.into();
        }
        self.nodes.push(value);
        match kind {
            "class" => {
                self.classes
                    .entry(name.to_string())
                    .or_insert_with(|| id.clone());
            }
            "function" | "method" => {
                self.functions.insert(name.to_string());
            }
            _ => {}
        }
        Some(Scope {
            id,
            prefix: format!("{qualified}::"),
            is_type: matches!(kind, "class" | "struct" | "enum"),
        })
    }

    /// Open a scope for the steps that `add` pushes.
    fn within(&mut self, scope: Scope, add: impl FnOnce(&mut Self)) {
        self.scopes.push(scope);
        self.work.push(Work::Leave);
        add(self);
    }

    /// Queue the named children of a node in source order.
    fn children(&mut self, node: Node<'t>, step: fn(Node<'t>) -> Work<'t>) {
        self.work.extend(named(node).into_iter().rev().map(step));
    }

    /// The comments directly before a node, one per line.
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

    /// Selector of a method definition, such as `a` or `a:b:`. Parameters
    /// without a keyword are left out.
    fn method_name(&self, node: Node<'_>) -> Option<String> {
        let children = named(node);
        let keywords = children.iter().filter(|c| c.kind() == "identifier");
        let mut keywords = keywords.map(|keyword| self.text(*keyword));
        if children.iter().any(|c| c.kind() == "method_parameter") {
            let name: String = keywords.map(|keyword| format!("{keyword}:")).collect();
            return Some(name).filter(|name| !name.is_empty());
        }
        keywords
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    }

    /// The declared name, or `<anonymous>`. Only pointers are unwrapped, so
    /// a block typedef is called `(^Name)`.
    fn name(&self, node: Node<'_>) -> String {
        if node.kind() == "method_definition" {
            if let Some(name) = self.method_name(node) {
                return name;
            }
        }
        if let Some(mut declarator) = field(node, "declarator") {
            while declarator.kind() == "pointer_declarator" {
                let inner = field(declarator, "declarator").or_else(|| declarator.named_child(0));
                match inner {
                    Some(inner) => declarator = inner,
                    None => break,
                }
            }
            if declarator.kind() == "function_declarator" {
                let inner = field(declarator, "declarator").or_else(|| declarator.named_child(0));
                declarator = inner.unwrap_or(declarator);
            }
            return self.text(declarator).to_string();
        }
        named(node)
            .into_iter()
            .find(|c| matches!(c.kind(), "identifier" | "type_identifier"))
            .map_or(ANONYMOUS, |name| self.text(name))
            .to_string()
    }

    fn is_static(&self, node: Node<'_>) -> bool {
        self.text(node)
            .trim_start_matches(is_space)
            .starts_with('+')
    }

    /// The class a method is declared to return. `id`, `instancetype` and
    /// types that are not identifiers count as none.
    fn return_type(&self, node: Node<'_>) -> Option<String> {
        if node.kind() != "method_definition" {
            return None;
        }
        let mut pending = vec![child_of_kind(node, "method_type")?];
        while let Some(node) = pending.pop() {
            if node.kind() == "type_identifier" {
                let name = trim(self.text(node));
                if !TYPE_QUALIFIERS.contains(&name) {
                    let is_type = name.starts_with(|c: char| !c.is_ascii_digit())
                        && name.chars().all(is_word)
                        && !matches!(name, "void" | "id" | "instancetype");
                    return is_type.then(|| name.to_string());
                }
            }
            pending.extend(named(node).into_iter().rev());
        }
        None
    }

    /// Declare a class interface or category and queue its members.
    fn class(&mut self, node: Node<'t>) {
        let extra = Extra {
            docstring: self.docstring(node),
            ..Extra::default()
        };
        let Some(scope) = self.declare("class", &self.name(node), node, extra) else {
            return;
        };
        if let Some(superclass) = field(node, "superclass") {
            self.reference(&scope.id, self.text(superclass), "extends", superclass);
        }
        // Type parameters look like protocols and count as such.
        for list in named(node) {
            if list.kind() != "parameterized_arguments" {
                continue;
            }
            for protocol in named(list) {
                let name = named(protocol)
                    .into_iter()
                    .find(|c| matches!(c.kind(), "type_identifier" | "identifier"));
                if let Some(name) = name {
                    self.reference(&scope.id, self.text(name), "implements", name);
                }
            }
        }
        let body = body_of(node).unwrap_or(node);
        self.within(scope, |this| this.children(body, Work::Visit));
    }

    /// Queue the members of an implementation, in the class that the file
    /// already has or in a new one.
    fn implementation(&mut self, node: Node<'t>) {
        self.work.push(Work::Scan(node));
        let Some(name) = child_of_kind(node, "identifier").map(|name| self.text(name)) else {
            return;
        };
        let scope = match self.classes.get(name) {
            Some(id) => Some(Scope {
                id: id.clone(),
                prefix: format!("{}{name}::", self.scope().prefix),
                is_type: true,
            }),
            None => self.declare("class", name, node, Extra::default()),
        };
        let Some(scope) = scope else {
            return;
        };
        self.within(scope, |this| {
            for definition in named(node).into_iter().rev() {
                if definition.kind() == "implementation_definition" {
                    this.children(definition, Work::Visit);
                }
            }
        });
    }

    fn protocol(&mut self, node: Node<'t>) {
        let extra = Extra {
            docstring: self.docstring(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare("protocol", &self.name(node), node, extra) {
            let body = body_of(node).unwrap_or(node);
            self.within(scope, |this| this.children(body, Work::Visit));
        }
    }

    /// Declare a struct, unless it is only a reference to one.
    fn structure(&mut self, node: Node<'t>) {
        let Some(body) = field(node, "body") else {
            return;
        };
        let extra = Extra {
            docstring: self.docstring(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare("struct", &self.name(node), node, extra) {
            self.embedded(node, &scope.id);
            self.within(scope, |this| this.children(body, Work::Visit));
        }
    }

    /// Reference the type of each struct field without a direct name.
    fn embedded(&mut self, node: Node<'_>, from: &str) {
        for child in named(node) {
            match child.kind() {
                "field_declaration" if child_of_kind(child, "field_identifier").is_none() => {
                    if let Some(name) = child_of_kind(child, "type_identifier") {
                        self.reference(from, self.text(name), "extends", name);
                    }
                }
                "field_declaration_list" => self.embedded(child, from),
                _ => {}
            }
        }
    }

    /// Declare an enumeration, unless it is only a reference to one.
    fn enumeration(&mut self, node: Node<'t>) {
        let Some(body) = body_of(node) else {
            return;
        };
        let extra = Extra {
            docstring: self.docstring(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare("enum", &self.name(node), node, extra) {
            self.within(scope, |this| this.children(body, Work::Member));
        }
    }

    fn enumerator(&mut self, node: Node<'_>) {
        if let Some(name) = field(node, "name") {
            self.declare("enum_member", self.text(name), node, Extra::default());
            return;
        }
        let children = named(node);
        if children.is_empty() {
            self.declare("enum_member", self.text(node), node, Extra::default());
        }
        for name in children {
            if name.kind() == "identifier" {
                self.declare("enum_member", self.text(name), name, Extra::default());
            }
        }
    }

    /// Declare a typedef, as the struct or enumeration it defines if any.
    /// Returns whether that took care of the children.
    fn alias(&mut self, node: Node<'t>) -> bool {
        let name = self.name(node);
        if name == ANONYMOUS {
            return false;
        }
        let extra = Extra {
            docstring: self.docstring(node),
            ..Extra::default()
        };
        let defined = named(node).into_iter().find(|c| {
            matches!(c.kind(), "enum_specifier" | "struct_specifier") && field(*c, "body").is_some()
        });
        match defined.map(|defined| defined.kind()) {
            Some("struct_specifier") => {
                if let Some(scope) = self.declare("struct", &name, node, extra) {
                    let inner =
                        field(node, "type").or_else(|| child_of_kind(node, "struct_specifier"));
                    self.within(scope.clone(), |this| {
                        if let Some(inner) = inner {
                            this.embedded(inner, &scope.id);
                            this.children(field(inner, "body").unwrap_or(inner), Work::Visit);
                        }
                    });
                }
                true
            }
            Some(_) => {
                if let Some(scope) = self.declare("enum", &name, node, extra) {
                    let body = child_of_kind(node, "enum_specifier").and_then(body_of);
                    self.within(scope, |this| {
                        if let Some(body) = body {
                            this.children(body, Work::Member);
                        }
                    });
                }
                true
            }
            None => {
                self.declare("type_alias", &name, node, extra);
                false
            }
        }
    }

    /// Declare a function or method and queue its body.
    fn function(&mut self, kind: &str, node: Node<'t>) {
        let name = self.name(node);
        let body = body_of(node);
        if kind == "function" && name == ANONYMOUS {
            self.work.extend(body.map(Work::Body));
            return;
        }
        let extra = Extra {
            docstring: self.docstring(node),
            is_static: Some(self.is_static(node)),
            return_type: self.return_type(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare(kind, &name, node, extra) {
            self.within(scope, |this| this.work.extend(body.map(Work::Body)));
        }
    }

    /// Name of the first declarator of a property. Blocks and function
    /// pointers have none.
    fn property_name(&self, node: Node<'_>) -> Option<&'a str> {
        let declaration = child_of_kind(node, "struct_declaration");
        let mut current = declaration.and_then(|d| child_of_kind(d, "struct_declarator"));
        while let Some(node) = current {
            current = field(node, "declarator").or_else(|| {
                named(node)
                    .into_iter()
                    .find(|c| matches!(c.kind(), "identifier" | "pointer_declarator"))
            });
            if let Some(name) = current.filter(|c| c.kind() == "identifier") {
                return Some(self.text(name));
            }
        }
        field(node, "name")
            .or_else(|| child_of_kind(node, "identifier"))
            .map(|name| self.text(name))
    }

    /// Declare a property. Its signature is the attribute list, or else the
    /// whole declaration, followed by the name.
    fn property(&mut self, node: Node<'_>) {
        let Some(name) = self.property_name(node) else {
            return;
        };
        let first = named(node).into_iter().find(|c| c.kind() != "identifier");
        let extra = Extra {
            docstring: self.docstring(node),
            signature: Some(match first.map_or("", |first| self.text(first)) {
                "" => name.to_string(),
                first => format!("{first} {name}"),
            }),
            is_static: Some(self.is_static(node)),
            ..Extra::default()
        };
        self.declare("property", name, node, extra);
    }

    /// Declare the variables of a declaration that are neither pointers,
    /// arrays nor initialized.
    fn variables(&mut self, node: Node<'_>) {
        let docstring = self.docstring(node);
        for name in named(node) {
            if name.kind() == "identifier" {
                let extra = Extra {
                    docstring: docstring.clone(),
                    exported: Some(false),
                    ..Extra::default()
                };
                self.declare("variable", self.text(name), name, extra);
            }
        }
    }

    /// Declare and reference an included file. Macros and empty paths are
    /// ignored.
    fn import(&mut self, node: Node<'_>) {
        let name = if let Some(path) = child_of_kind(node, "system_lib_string") {
            let path = self.text(path);
            let path = path.strip_prefix('<').unwrap_or(path);
            path.strip_suffix('>').unwrap_or(path)
        } else {
            let path = child_of_kind(node, "string_literal");
            match path.and_then(|path| child_of_kind(path, "string_content")) {
                Some(path) => self.text(path),
                None => return,
            }
        };
        if name.is_empty() {
            return;
        }
        let extra = Extra {
            signature: Some(trim(self.text(node)).to_string()),
            ..Extra::default()
        };
        self.declare("import", name, node, extra);
        let from = self.scope().id.clone();
        self.reference(&from, name, "imports", node);
        self.imports.push(name);
    }

    /// Record a function call or message, if the node is one. The caller
    /// queues the arguments.
    fn call(&mut self, node: Node<'_>) {
        let from = self.scope().id.clone();
        let callee = match node.kind() {
            "call_expression" => self.callee(node),
            "message_expression" => self.message(node, &from),
            _ => return,
        };
        let callee = unparenthesize(&callee);
        if !callee.is_empty() {
            self.reference(&from, callee, "calls", node);
        }
    }

    /// The called name, with its receiver if that is a plain identifier. A
    /// callee that is no name is kept as text.
    fn callee(&self, node: Node<'_>) -> String {
        let Some(callee) = field(node, "function").or_else(|| node.named_child(0)) else {
            return String::new();
        };
        if callee.kind() != "field_expression" {
            return self.text(callee).to_string();
        }
        let member = field(callee, "field").or_else(|| callee.named_child(1));
        let Some(member) = member.map(|member| self.text(member)) else {
            return String::new();
        };
        let receiver = field(callee, "argument").or_else(|| callee.named_child(0));
        match receiver {
            Some(receiver) if is_literal(receiver) => String::new(),
            Some(receiver) if matches!(receiver.kind(), "identifier" | "field_identifier") => {
                match self.text(receiver) {
                    "self" | "this" | "cls" | "super" => member.to_string(),
                    receiver => format!("{receiver}.{member}"),
                }
            }
            _ => member.to_string(),
        }
    }

    /// Selector of a message, or none if it has no keywords.
    fn selector(&self, node: Node<'_>) -> Option<String> {
        let mut keywords = named(node)
            .into_iter()
            .zip(0..)
            .filter(|(_, index)| node.field_name_for_named_child(*index) == Some("method"))
            .map(|(keyword, _)| self.text(keyword))
            .peekable();
        keywords.peek()?;
        if node.children(&mut node.walk()).any(|c| c.kind() == ":") {
            return Some(keywords.map(|keyword| format!("{keyword}:")).collect());
        }
        keywords.next().map(str::to_string)
    }

    /// The selector of a message with its receiver. A receiver that looks
    /// like a class is referenced too.
    fn message(&mut self, node: Node<'_>, from: &str) -> String {
        let Some(selector) = self.selector(node) else {
            return String::new();
        };
        let Some(receiver) = field(node, "receiver") else {
            return selector;
        };
        if receiver.kind() == "message_expression" {
            return self.chained(receiver, selector);
        }
        match self.text(receiver) {
            "" | "self" | "super" => selector,
            name => {
                if is_class_name(name) {
                    self.reference(from, name, "references", receiver);
                }
                format!("{name}.{selector}")
            }
        }
    }

    /// The selector of a message to the result of another. For a unary one
    /// to what a class returned, that is `Class.selector().name`, which lets
    /// resolution use the declared return type.
    fn chained(&self, receiver: Node<'_>, selector: String) -> String {
        if selector.is_empty() || !selector.chars().all(is_word) {
            return selector;
        }
        let class = field(receiver, "receiver")
            .filter(|class| class.kind() == "identifier")
            .map(|class| self.text(class))
            .filter(|class| class.starts_with(|c: char| c.is_ascii_uppercase()));
        let inner = self.selector(receiver).filter(|inner| !inner.is_empty());
        match (class, inner) {
            (Some(class), Some(inner)) => format!("{class}.{inner}().{selector}"),
            _ => selector,
        }
    }

    /// The function that a value names: `f`, `&f` or `@selector(f)`. The
    /// grammar has no nodes for the keywords of `@selector(f:)`.
    fn function_value(&self, mut value: Node<'t>) -> Option<Node<'t>> {
        for _ in 0..5 {
            match value.kind() {
                "identifier" => return Some(value),
                "pointer_expression" if value.child(0)?.kind() == "&" => {
                    value = field(value, "argument")?;
                }
                "selector_expression" => return value.named_child(0),
                _ => return None,
            }
        }
        None
    }

    /// Collect the functions that a node passes, assigns or lists.
    fn capture(&mut self, node: Node<'t>) {
        let is_list = matches!(node.kind(), "initializer_list" | "initializer_pair");
        let values = match node.kind() {
            "argument_list" | "initializer_list" => named(node),
            "initializer_pair" => {
                let last = node.named_child_count().checked_sub(1);
                field(node, "value")
                    .or_else(|| last.and_then(|last| node.named_child(last)))
                    .into_iter()
                    .collect()
            }
            "init_declarator" => field(node, "value").into_iter().collect(),
            "assignment_expression" => {
                // `x.handler = handler` stores a parameter.
                let left = field(node, "left").or_else(|| {
                    let has_both = node.named_child_count() >= 2;
                    node.named_child(0).filter(|_| has_both)
                });
                let target = left.map_or("", |left| last_identifier(self.text(left)));
                field(node, "right")
                    .filter(|right| target.is_empty() || trim(self.text(*right)) != target)
                    .into_iter()
                    .collect()
            }
            _ => return,
        };
        let from = &self.scope().id;
        let ungated = is_list && from.starts_with("file:");
        let found: Vec<_> = values
            .into_iter()
            .filter_map(|value| self.function_value(value))
            .map(|value| Candidate {
                from: from.clone(),
                name: trim(self.text(value)),
                line: value.start_position().row + 1,
                column: self.start_column(value),
                ungated,
            })
            .filter(|c| !c.name.is_empty() && !NOT_FUNCTIONS.contains(&c.name))
            .collect();
        self.candidates.extend(found);
    }

    /// Capture in all of a node, but not in functions inside it.
    fn scan(&mut self, node: Node<'t>) {
        let mut pending = vec![(node, 0)];
        while let Some((node, depth)) = pending.pop() {
            if depth > 0 && node.kind() == "function_definition" {
                continue;
            }
            self.capture(node);
            if depth < SCAN_DEPTH {
                let children = named(node).into_iter().rev();
                pending.extend(children.map(|child| (child, depth + 1)));
            }
        }
    }

    /// Reference the captured names that this file defines or imports, once
    /// for each symbol using them.
    fn function_references(&mut self) {
        let candidates = std::mem::take(&mut self.candidates);
        // Protobuf headers are generated.
        if self.path.ends_with(".pb.h") || self.path.ends_with(".pb.cc") {
            return;
        }
        let imported: HashSet<_> = self
            .imports
            .iter()
            .filter_map(|import| imported_name(import))
            .collect();
        let mut seen = HashSet::new();
        for candidate in candidates {
            let Candidate {
                from,
                name,
                line,
                column,
                ungated,
            } = candidate;
            let is_known = ungated || self.functions.contains(name) || imported.contains(name);
            if is_known && seen.insert((from.clone(), name)) {
                self.refs.push(json!({
                    "fromNodeId": from, "referenceName": name,
                    "referenceKind": "function_ref", "line": line, "column": column,
                }));
            }
        }
    }

    /// Declare what a node outside any function declares and queue what it
    /// contains.
    fn visit(&mut self, node: Node<'t>) {
        if node.kind() == "class_implementation" {
            self.implementation(node);
            return;
        }
        self.capture(node);
        let in_type = self.scope().is_type;
        match node.kind() {
            "function_definition" => self.function("function", node),
            "method_definition" if in_type => self.function("method", node),
            "method_definition" => self.function("function", node),
            "class_interface" => self.class(node),
            "protocol_declaration" => self.protocol(node),
            "struct_specifier" => self.structure(node),
            "enum_specifier" => self.enumeration(node),
            "type_definition" => {
                if !self.alias(node) {
                    self.children(node, Work::Visit);
                }
            }
            "property_declaration" if in_type => {
                self.property(node);
                self.scan(node);
            }
            "declaration" if !in_type => {
                self.variables(node);
                self.scan(node);
            }
            kind => {
                if kind == "preproc_include" {
                    self.import(node);
                }
                self.call(node);
                self.children(node, Work::Visit);
            }
        }
    }

    /// Declare the functions and types in a function and record its calls.
    fn body(&mut self, node: Node<'t>) {
        self.capture(node);
        self.call(node);
        match node.kind() {
            "function_definition" if !matches!(&*self.name(node), "" | ANONYMOUS) => {
                self.function("function", node);
            }
            "class_interface" => self.class(node),
            "protocol_declaration" => self.protocol(node),
            "struct_specifier" => self.structure(node),
            "enum_specifier" => self.enumeration(node),
            _ => self.children(node, Work::Body),
        }
    }

    fn run(&mut self, root: Node<'t>) {
        self.work.push(Work::Visit(root));
        while let Some(work) = self.work.pop() {
            match work {
                Work::Visit(node) => self.visit(node),
                Work::Body(node) => self.body(node),
                Work::Member(node) if node.kind() == "enumerator" => self.enumerator(node),
                Work::Member(node) => self.visit(node),
                Work::Scan(node) => self.scan(node),
                Work::Leave => {
                    self.scopes.pop();
                }
            }
        }
        self.function_references();
    }
}

/// Extract a file whose tree `root` was parsed from `source`.
pub(crate) fn extract(path: &str, source: &str, root: Node<'_>) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "objc", "updatedAt": now,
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
        classes: HashMap::new(),
        functions: HashSet::new(),
        imports: Vec::new(),
        candidates: Vec::new(),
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

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::objc_language()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error(), "{source}");
        let mut result = extract(path, source, tree.root_node()).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    fn list<'v>(result: &'v Value, key: &str) -> &'v [Value] {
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
        let result = run("m/U.m", source);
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
        let result = run("m/U.m", source);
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
        let file = "file:m/U.m";
        let import = "import:561cfcb874662c7dea67f39a3b2c02dc";
        let class = "class:44da2ea78126770e41a8f5f5298686d2";
        let method = "method:ebf216414ac06971f4c83519a9ca8361";
        assert_eq!(
            run(
                "m/U.m",
                "#import \"A.h\"\r\n/* \u{1F600} doc */ @interface Foo : Bar\r\n@end\r\n@implementation Foo\r\n+ (nullable Bar *)a:(int)x b:(int)y { s(@\"\u{1F600}\"); [Bar c]; }\r\n@end\r\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "U.m", "qualifiedName": "m/U.m",
                    "filePath": "m/U.m", "language": "objc", "startLine": 1, "endLine": 7,
                    "startColumn": 0, "endColumn": 0, "isExported": false,
                }, {
                    "id": import, "kind": "import", "name": "A.h", "qualifiedName": "A.h",
                    "filePath": "m/U.m", "language": "objc", "startLine": 1, "endLine": 2,
                    "startColumn": 0, "endColumn": 0, "signature": "#import \"A.h\"",
                }, {
                    "id": class, "kind": "class", "name": "Foo", "qualifiedName": "Foo",
                    "filePath": "m/U.m", "language": "objc", "startLine": 2, "endLine": 3,
                    "startColumn": 13, "endColumn": 4, "docstring": "\u{1F600} doc",
                }, {
                    "id": method, "kind": "method", "name": "a:b:",
                    "qualifiedName": "Foo::a:b:", "filePath": "m/U.m", "language": "objc",
                    "startLine": 5, "endLine": 5, "startColumn": 0, "endColumn": 58,
                    "isStatic": true, "returnType": "Bar",
                }],
                "edges": [
                    {"source": file, "target": import, "kind": "contains"},
                    {"source": file, "target": class, "kind": "contains"},
                    {"source": class, "target": method, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": file, "referenceName": "A.h", "referenceKind": "imports",
                    "line": 1, "column": 0,
                }, {
                    "fromNodeId": class, "referenceName": "Bar", "referenceKind": "extends",
                    "line": 2, "column": 30,
                }, {
                    "fromNodeId": method, "referenceName": "s", "referenceKind": "calls",
                    "line": 5, "column": 38,
                }, {
                    "fromNodeId": method, "referenceName": "Bar", "referenceKind": "references",
                    "line": 5, "column": 49,
                }, {
                    "fromNodeId": method, "referenceName": "Bar.c", "referenceKind": "calls",
                    "line": 5, "column": 48,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn interfaces_have_supertypes_and_properties() {
        let source = r##"@interface A : B <C, N>
{
  struct In { Foo *x; Bar y; } z;
}
@property (class) int x, y;
@property id<P> d;
@property IBOutlet UIView *v;
@property void (^skipped)(int);
@property NSString **pp;
@property /* c */ int cc;
- (void)skipped;
@end
@interface A (Cat) <D>
@property int more;
@end
@interface G<T> : B<U>
@end
@protocol P <Q>
@property int skipped;
- (void)m:(int)a __attribute__((foo(cb)));
@end
@protocol Skipped;
@class Skipped;"##;
        check(
            source,
            &[
                "class A 1 0",
                "struct A::In 3 2",
                "property A::x 5 0",
                "property A::d 6 0",
                "property A::v 7 0",
                "property A::pp 9 0",
                "property A::cc 10 0",
                "class A 13 0",
                "property A::more 14 0",
                "class G 16 0",
                "protocol P 18 0",
            ],
            &[
                "A extends B 1 15",
                "A implements C 1 18",
                "A implements N 1 21",
                "A::In extends Foo 3 14",
                "A implements D 13 20",
                "G extends B 16 18",
                "G implements T 16 13",
                "G implements U 16 20",
                "P calls foo 20 32",
            ],
        );
        property(
            source,
            "signature",
            &[
                "-",
                "-",
                "(class) x",
                "id<P> d; d",
                "IBOutlet UIView *v; v",
                "NSString **pp; pp",
                "/* c */ cc",
                "-",
                "int more; more",
                "-",
                "-",
            ],
        );
        property(
            source,
            "isStatic",
            &[
                "-", "-", "false", "false", "false", "false", "false", "-", "false", "-", "-",
            ],
        );
    }

    #[test]
    fn implementations_reuse_the_first_class() {
        let source = r##"@interface First : Base
@end
@interface First (Cat)
@end
@implementation First
- (void)a { }
@end
@implementation First (Cat)
+ (void)b { }
@end
@implementation Second : Skipped { int x; }
- (void)c; { }
int g = f(1);
struct K { int a; };
int h(void) { return i(); }
@synthesize p = _p;
@end"##;
        check(
            source,
            &[
                "class First 1 0",
                "class First 3 0",
                "method First::a 6 0",
                "method First::b 9 0",
                "class Second 11 0",
                "method Second::c 12 0",
                "struct Second::K 14 0",
                "function Second::h 15 0",
            ],
            &[
                "First extends Base 1 19",
                "Second calls f 13 8",
                "Second::h calls i 15 21",
            ],
        );
        property(
            source,
            "isStatic",
            &["-", "-", "false", "true", "-", "false", "-", "false"],
        );
    }

    #[test]
    fn methods_have_selectors_and_return_types() {
        let source = r##"@implementation A
- (Foo *)a { }
- (nullable Foo *)b { }
- (__kindof Foo *)c { }
- (NSArray<Foo *> *)d { }
- (instancetype)e { }
- (id)f { }
- (nonnull instancetype)g { }
- (void)h { }
- (id<P>)i { }
- j { }
- (NSString * _Nonnull)k { }
- (BOOL)l { }
- (const Foo *)m { }
+ (Foo *)n:(int)x o:(Bar *)y { }
- (void)p:(int)x :(int)y { }
- (void)q:(int)x, ... { }
@end"##;
        check(
            source,
            &[
                "class A 1 0",
                "method A::a 2 0",
                "method A::b 3 0",
                "method A::c 4 0",
                "method A::d 5 0",
                "method A::e 6 0",
                "method A::f 7 0",
                "method A::g 8 0",
                "method A::h 9 0",
                "method A::i 10 0",
                "method A::j 11 0",
                "method A::k 12 0",
                "method A::l 13 0",
                "method A::m 14 0",
                "method A::n:o: 15 0",
                "method A::p: 16 0",
                "method A::q: 17 0",
            ],
            &[],
        );
        property(
            source,
            "returnType",
            &[
                "-", "Foo", "Foo", "Foo", "NSArray", "-", "-", "-", "-", "-", "-", "NSString", "-",
                "Foo", "Foo", "-", "-",
            ],
        );
    }

    #[test]
    fn c_declarations_and_typedefs() {
        let source = r##"struct S { Foo *x; Bar y; struct Inner { int k; } i; enum Deep { D1 } e; };
struct Skipped;
enum E { E1, E2 = f(1) };
enum { Anon };
typedef struct { Foo *x; } T1;
typedef struct Tag { int a; } T2, *Skipped;
typedef enum Color { Red } Color;
typedef enum : int { Blue } Shade;
typedef struct S S2;
typedef void (^Blk)(int);
typedef Foo *Bar;
int plain, other;
int *skipped;
int skipped = f(2);
void skipped(void);
static struct { int a; } q;
int f(void) { }
int *g(void) { }
int (*h(void))(int) { }
static inline Foo *k(int a) { }
T (l)(int a) { }
extern "C" {
void n(void) { }
}
M(1);"##;
        check(
            source,
            &[
                "struct S 1 0",
                "struct S::Inner 1 26",
                "enum S::Deep 1 53",
                "enum_member S::Deep::D1 1 65",
                "enum E 3 0",
                "enum_member E::E1 3 9",
                "enum_member E::E2 3 13",
                "enum <anonymous> 4 0",
                "enum_member <anonymous>::Anon 4 7",
                "struct T1 5 0",
                "struct T2 6 0",
                "enum Color 7 0",
                "enum_member Color::Red 7 21",
                "enum Shade 8 0",
                "enum_member Shade::Blue 8 21",
                "type_alias S2 9 0",
                "type_alias (^Blk) 10 0",
                "type_alias Bar 11 0",
                "variable plain 12 4",
                "variable other 12 11",
                "variable q 16 25",
                "function f 17 0",
                "function g 18 0",
                "function (*h(void)) 19 0",
                "function k 20 0",
                "function (l) 21 0",
                "function n 23 0",
            ],
            &[
                "S extends Foo 1 11",
                "T1 extends Foo 5 17",
                "file calls M 25 0",
            ],
        );
        property(
            source,
            "isExported",
            &[
                "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-", "-",
                "-", "-", "false", "false", "false", "-", "-", "-", "-", "-", "-",
            ],
        );
    }

    #[test]
    fn includes_are_imports() {
        let source = r##"#import <UIKit/UIKit.h>
#include "Foo.h"
#include ""
#include HEADER
@import Skipped;
#if X
  #import "Y.h" // why
int a;
#endif
void f(void) {
#include "skipped.h"
}
"##;
        check(
            source,
            &[
                "import UIKit/UIKit.h 1 0",
                "import Foo.h 2 0",
                "import Y.h 7 2",
                "variable a 8 4",
                "function f 10 0",
            ],
            &[
                "file imports UIKit/UIKit.h 1 0",
                "file imports Foo.h 2 0",
                "file imports Y.h 7 2",
            ],
        );
        property(
            source,
            "signature",
            &[
                "#import <UIKit/UIKit.h>",
                "#include \"Foo.h\"",
                "#import \"Y.h\" // why",
                "-",
                "-",
            ],
        );
    }

    #[test]
    fn messages_have_receivers_and_selectors() {
        let source = r##"@implementation A
- (void)go {
  [super init];
  [self a:1 /*c*/ b:2];
  [obj a:1, 2, nil];
  [@"s" foo];
  [(id)x foo];
  [[a b] c];
  [[a b] c:1];
  [[Foo make:1] go];
  [[Foo make] go:2];
  [[[Foo alloc] init] go];
  [Foo<Bar *> make];
  [self.x go];
  [x class];
  [[self b] c];
  [[Foo.x y] z];
  q(^{ [x y]; }, @"%@", [Foo bar:[Baz new]]);
  [x a:b ? c : d];
}
@end"##;
        check(
            source,
            &["class A 1 0", "method A::go 2 0"],
            &[
                "A::go calls init 3 2",
                "A::go calls a:b: 4 2",
                "A::go calls obj.a: 5 2",
                "A::go calls @\"s\".foo 6 2",
                "A::go calls (id)x.foo 7 2",
                "A::go calls c 8 2",
                "A::go calls a.b 8 3",
                "A::go calls c: 9 2",
                "A::go calls a.b 9 3",
                "A::go calls Foo.make:().go 10 2",
                "A::go references Foo 10 4",
                "A::go calls Foo.make: 10 3",
                "A::go calls go: 11 2",
                "A::go references Foo 11 4",
                "A::go calls Foo.make 11 3",
                "A::go calls go 12 2",
                "A::go calls Foo.alloc().init 12 3",
                "A::go references Foo 12 5",
                "A::go calls Foo.alloc 12 4",
                "A::go calls Foo<Bar *>.make 13 2",
                "A::go calls self.x.go 14 2",
                "A::go calls x.class 15 2",
                "A::go calls c 16 2",
                "A::go calls b 16 3",
                "A::go calls z 17 2",
                "A::go calls Foo.x.y 17 3",
                "A::go calls q 18 2",
                "A::go calls x.y 18 7",
                "A::go references Foo 18 25",
                "A::go calls Foo.bar: 18 24",
                "A::go references Baz 18 34",
                "A::go calls Baz.new 18 33",
                "A::go calls x.a: 19 2",
            ],
        );
    }

    #[test]
    fn calls_keep_plain_receivers() {
        let source = r##"void go(void) {
  f(1);
  (*f)(1);
  ( f )(1);
  @"s".skipped();
  @[a].skipped();
  @{}.dict();
  a.b.c();
  self.blk(1);
  p->q();
  f()(1);
  f().g();
  arr[0](1);
  @try { f1(); } @catch (E *e) { f2(); } @finally { f3(); }
}"##;
        check(
            source,
            &["function go 1 0"],
            &[
                "go calls f 2 2",
                "go calls f 3 2",
                "go calls f 4 2",
                "go calls dict 7 2",
                "go calls c 8 2",
                "go calls blk 9 2",
                "go calls p.q 10 2",
                "go calls f() 11 2",
                "go calls f 11 2",
                "go calls g 12 2",
                "go calls f 12 2",
                "go calls arr[0] 13 2",
                "go calls f1 14 9",
                "go calls f2 14 33",
                "go calls f3 14 52",
            ],
        );
    }

    #[test]
    fn functions_can_declare_types_and_functions() {
        let source = r##"void go(void) {
  struct Q { int a; } q;
  struct { int b; } r;
  enum { L1 } e;
  struct Q skipped;
  int skipped;
  int inner(void) { return deep(1); }
  last();
}"##;
        check(
            source,
            &[
                "function go 1 0",
                "struct go::Q 2 2",
                "struct go::<anonymous> 3 2",
                "enum go::<anonymous> 4 2",
                "enum_member go::<anonymous>::L1 4 9",
                "function go::inner 7 2",
            ],
            &["go::inner calls deep 7 27", "go calls last 8 2"],
        );
    }

    #[test]
    fn functions_used_as_values_are_referenced() {
        let source = r##"#import "Foo.h"
#import <objc/runtime.h>
#import <vector>
static void cb(int a) {
  reg(h, runtime, vector, cb, cb, other, @selector(go), @selector(go:), (cb), nil);
}
static T t[] = { cb, { .x = cb2 }, &cb3, *cb4, NULL, sizeof(cb5) };
static T u = cb6, w = h, v = cb;
@implementation A
- (void)go {
  T l[] = { cb7, cb };
  x = &cb;
  g(^{ g(cb); }, go);
}
- (void)two {
  l.cb = cb;
  l.go = go;
  l.y = go;
}
int f(void) { g(go); }
static T v = { cb8 };
@end"##;
        check(
            source,
            &[
                "import Foo.h 1 0",
                "import objc/runtime.h 2 0",
                "import vector 3 0",
                "function cb 4 0",
                "class A 9 0",
                "method A::go 10 0",
                "method A::two 15 0",
                "function A::f 20 0",
            ],
            &[
                "file imports Foo.h 1 0",
                "file imports objc/runtime.h 2 0",
                "file imports vector 3 0",
                "cb calls reg 5 2",
                "A::go calls g 13 2",
                "A::go calls g 13 7",
                "A::f calls g 20 14",
                "cb function_ref h 5 6",
                "cb function_ref vector 5 18",
                "cb function_ref cb 5 26",
                "cb function_ref go 5 51",
                "file function_ref cb 7 17",
                "file function_ref cb3 7 36",
                "file function_ref cb2 7 28",
                "file function_ref h 8 22",
                "A::go function_ref cb 11 17",
                "A::go function_ref go 13 17",
                "A::two function_ref go 18 8",
                "A::f function_ref go 20 16",
                "file function_ref cb7 11 12",
                "file function_ref go 13 17",
                "file function_ref cb8 21 15",
            ],
        );
        let source = r##"void cb(void) { }
@implementation A
- (void)stored { l.cb = cb; l->cb = cb; }
- (void)deep { if (a) { while (b) { for (;;) { do { g(cb); } while (1); } } } }
- (void)local { T cb1 = cb; }
@end"##;
        check(
            source,
            &[
                "function cb 1 0",
                "class A 2 0",
                "method A::stored 3 0",
                "method A::deep 4 0",
                "method A::local 5 0",
            ],
            &[
                "A::deep calls g 4 52",
                "A::deep function_ref cb 4 54",
                "A::local function_ref cb 5 24",
                "file function_ref cb 5 24",
            ],
        );
    }

    #[test]
    fn docstrings_join_the_comments_before_a_declaration() {
        let source = r##"/** one
 * two
 * # three
 */
@interface A
// four
@property int x;
/*! five **/
@property int y;
/**/
@property int z;
@end
/// six
//! seven
@protocol P
@end
// eight
struct S { int a; };
// nine
enum E { E1 };
// ten
typedef int T;
// eleven
int v;
// twelve
void f(void) { }
@implementation A
// lost
- (void)m { }
// lost
@end"##;
        check(
            source,
            &[
                "class A 5 0",
                "property A::x 7 0",
                "property A::y 9 0",
                "property A::z 11 0",
                "protocol P 15 0",
                "struct S 18 0",
                "enum E 20 0",
                "enum_member E::E1 20 9",
                "type_alias T 22 0",
                "variable v 24 4",
                "function f 26 0",
                "method A::m 29 0",
            ],
            &[],
        );
        property(
            source,
            "docstring",
            &[
                "one\ntwo\n# three",
                "four",
                "five",
                "/",
                "six\nseven",
                "eight",
                "nine",
                "-",
                "ten",
                "eleven",
                "twelve",
                "-",
            ],
        );
    }

    #[test]
    fn files_may_be_empty_or_generated() {
        check("", &[], &[]);
        let source = "void cb(void) { cb(cb); }";
        let count = |path| list(&run(path, source), "unresolvedReferences").len();
        assert_eq!(count("m/U.h"), 2);
        assert_eq!(count("m/U.pb.h"), 1);
    }

    #[test]
    fn long_expressions_do_not_overflow_the_stack() {
        let sum = vec!["f(1)"; 20_000].join(" + ");
        let result = run("m/U.m", &format!("void a(void) {{ x = {sum}; }}"));
        assert_eq!(list(&result, "unresolvedReferences").len(), 20_000);
    }
}
