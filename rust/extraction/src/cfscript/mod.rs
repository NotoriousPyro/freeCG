// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/cfscript.ts and cfquery.ts,
//! together with the parts of SpannerCG's src/extraction/tree-sitter.ts that drive them.
//!
//! This is the raw extractor. A component is named `<anonymous>` here, and
//! the CFML wrapper renames it, shifts lines and sets the final language.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns and
//! signature limits count UTF-16 code units. A limit that splits a surrogate
//! pair leaves U+FFFD, since a Rust string cannot hold half of one.
//!
//! The reference shares its variable handling with JavaScript, so its React,
//! RTK Query, Vuex and Pinia rules apply to CFScript and are kept.

use crate::trees::Fields;
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

const ANONYMOUS: &str = "<anonymous>";
const STORE_COLLECTIONS: [&str; 3] = ["actions", "mutations", "getters"];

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

/// Named children of the call's argument list.
fn arguments(call: Node<'_>) -> Vec<Node<'_>> {
    field(call, "arguments").map_or_else(Vec::new, named)
}

fn is_function_value(node: Node<'_>) -> bool {
    matches!(node.kind(), "arrow_function" | "function_expression")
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

/// Drop one leading and one trailing quote, matching or not.
fn unquote<'s>(text: &'s str, quotes: &[char]) -> &'s str {
    let text = text.strip_prefix(quotes).unwrap_or(text);
    text.strip_suffix(quotes).unwrap_or(text)
}

/// The first `limit` UTF-16 code units, and whether the text fills them.
fn clip(text: &str, limit: usize) -> (String, bool) {
    let units: Vec<u16> = text.encode_utf16().take(limit).collect();
    (String::from_utf16_lossy(&units), units.len() >= limit)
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

/// Inner name of a parenthesized callee such as `(f)`.
fn parenthesized_name(callee: &str) -> Option<&str> {
    let inner = trim(callee.strip_prefix('(')?.strip_suffix(')')?);
    let inner = inner
        .strip_prefix('*')
        .map_or(inner, |t| t.trim_start_matches(is_space));
    (inner.starts_with(|c: char| is_word(c) && !c.is_ascii_digit())
        && inner.chars().all(|c| is_word(c) || c == '.'))
    .then_some(inner)
}

/// Last segment of a constructor or decorator. Text from the first `<` is
/// dropped. A quoted path such as `"a.B"` keeps its closing quote.
fn last_segment(text: &str) -> &str {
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

/// `scope.name` under one of the scopes that are local to a file.
fn is_scoped_receiver(text: &str) -> bool {
    text.split_once('.').is_some_and(|(scope, name)| {
        ["variables", "this", "local", "arguments"]
            .iter()
            .any(|known| scope.eq_ignore_ascii_case(known))
            && name.starts_with(|c: char| is_word(c) && !c.is_ascii_digit())
            && name.chars().all(is_word)
    })
}

/// Whether `word` occurs in the text between ASCII word boundaries.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        !text[..at].ends_with(is_word) && !text[at + word.len()..].starts_with(is_word)
    })
}

/// RTK Query's generated hook names, such as `useGetUserQuery`.
fn is_rtk_hook(name: &str) -> bool {
    name.strip_prefix("use").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_uppercase())
            && rest.chars().all(|c| c.is_ascii_alphanumeric())
            && (rest[1..].ends_with("Query") || rest[1..].ends_with("Mutation"))
    })
}

/// The object literal a function returns, directly or from a top-level return.
fn returned_object(function: Node<'_>) -> Option<Node<'_>> {
    let body = field(function, "body")?;
    if let Some(object) = as_object(body) {
        return Some(object);
    }
    if body.kind() != "statement_block" {
        return None;
    }
    named(body)
        .into_iter()
        .filter(|statement| statement.kind() == "return_statement")
        .flat_map(named)
        .find_map(as_object)
}

/// An object literal, possibly in parentheses.
fn as_object(node: Node<'_>) -> Option<Node<'_>> {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "object" => return Some(node),
            "parenthesized_expression" => stack.extend(named(node).into_iter().rev()),
            _ => {}
        }
    }
    None
}

/// The object returned by a function argument of a call, looking through up
/// to four nested calls. The depth limit bounds the recursion.
fn initializer_object(call: Node<'_>, depth: usize) -> Option<Node<'_>> {
    if depth > 4 {
        return None;
    }
    arguments(call).into_iter().find_map(|argument| {
        if is_function_value(argument) {
            returned_object(argument)
        } else if argument.kind() == "call_expression" {
            initializer_object(argument, depth + 1)
        } else {
            None
        }
    })
}

/// An open symbol. The file has no name, as it adds none to its members.
struct Scope {
    id: String,
    name: Option<String>,
    is_type: bool,
}

/// Pending work. The reference recurses, but deeply nested source would
/// overflow a native stack, so the walk keeps its own.
enum Task<'t> {
    /// Walk a node at file or component level.
    Visit(Node<'t>),
    /// Walk a node inside a function or initializer.
    Body(Node<'t>),
    /// Declare a function, under an explicit name if one is given.
    Function(Node<'t>, Option<String>),
    /// Declare one variable of a declaration with this docstring.
    Variable(Node<'t>, Option<String>),
    /// Declare an RTK Query endpoint: its key and its builder call.
    Endpoint(Node<'t>, Node<'t>),
    /// Close the innermost symbol.
    Close,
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

struct Extractor<'a, 't> {
    path: &'a str,
    source: &'a str,
    language: &'a str,
    /// CFScript declares symbols. CFQuery only has calls.
    script: bool,
    ascii: bool,
    /// Whether the file uses at least two words of the Vue store vocabulary.
    vue_store: bool,
    now: u64,
    scopes: Vec<Scope>,
    tasks: Vec<Task<'t>>,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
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

    /// Queue tasks so that they run in the given order, before older ones.
    fn queue(&mut self, tasks: impl DoubleEndedIterator<Item = Task<'t>>) {
        self.tasks.extend(tasks.rev());
    }

    fn in_type(&self) -> bool {
        self.scopes.last().is_some_and(|scope| scope.is_type)
    }

    /// Reference `name` from the innermost open symbol.
    fn reference(&mut self, name: &str, kind: &str, at: Node<'_>) {
        let from = self.scopes.last().map(|scope| scope.id.clone());
        if let Some(from) = from {
            self.reference_from(&from, name, kind, at);
        }
    }

    fn reference_from(&mut self, from: &str, name: &str, kind: &str, at: Node<'_>) {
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
        let mut qualified: Vec<&str> = self
            .scopes
            .iter()
            .filter_map(|scope| scope.name.as_deref())
            .collect();
        qualified.push(name);
        let mut value = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified.join("::"),
            "filePath": self.path, "language": self.language, "updatedAt": self.now,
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
        if let Some(parent) = self.scopes.last() {
            self.edges
                .push(json!({"source": parent.id, "target": id, "kind": "contains"}));
        }
        Some(Scope {
            id,
            name: Some(name.to_string()),
            is_type: matches!(kind, "class" | "interface"),
        })
    }

    /// Cleaned text of the comments directly before a node, or before the
    /// variable declaration that holds it.
    fn docstring(&self, node: Node<'_>) -> Option<String> {
        let mut anchor = node;
        while let Some(parent) = anchor.parent().filter(|parent| {
            matches!(
                parent.kind(),
                "variable_declaration" | "variable_declarator"
            )
        }) {
            anchor = parent;
        }
        let mut comments = Vec::new();
        let mut sibling = anchor.prev_named_sibling();
        while let Some(comment) = sibling.filter(|s| s.kind() == "comment") {
            comments.push(clean_comment(self.text(comment)));
            sibling = comment.prev_named_sibling();
        }
        comments.reverse();
        (!comments.is_empty()).then(|| trim(&comments.join("\n")).to_string())
    }

    /// Access modifiers count in lower case only. `remote` is public.
    fn visibility(&self, node: Node<'_>) -> Option<&'static str> {
        node.children(&mut node.walk())
            .filter(|child| child.kind() == "access_type")
            .find_map(|child| match self.text(child) {
                "public" | "remote" => Some("public"),
                "private" => Some("private"),
                "package" => Some("internal"),
                _ => None,
            })
    }

    /// The name field, else the first identifier. Function values without a
    /// name field stay anonymous.
    fn name(&self, node: Node<'_>) -> &'a str {
        if let Some(name) = field(node, "name") {
            return self.text(name);
        }
        if is_function_value(node) {
            return ANONYMOUS;
        }
        child_of_kind(node, "identifier").map_or(ANONYMOUS, |name| self.text(name))
    }

    /// Object key without quotes.
    fn key(&self, key: Node<'_>) -> String {
        unquote(self.text(key), &['\'', '"', '`']).to_string()
    }

    /// Reference the decorators inside or directly before a declaration.
    fn decorators(&mut self, node: Node<'_>, id: &str) {
        for child in named(node) {
            self.decorator(child, id);
        }
        let mut sibling = node.prev_named_sibling();
        while let Some(before) = sibling {
            if before.kind() == "decorator" {
                self.decorator(before, id);
            } else if before.start_byte() != node.start_byte() {
                break;
            }
            sibling = before.prev_named_sibling();
        }
    }

    fn decorator(&mut self, node: Node<'_>, id: &str) {
        if node.kind() != "decorator" {
            return;
        }
        let target = named(node)
            .into_iter()
            .find_map(|child| match child.kind() {
                "call_expression" => field(child, "function").or_else(|| child.named_child(0)),
                "identifier" | "member_expression" => Some(child),
                _ => None,
            });
        if let Some(target) = target {
            self.reference_from(id, last_segment(self.text(target)), "decorates", node);
        }
    }

    /// Handle one node at file or component level, then its children unless a
    /// declaration has taken them over.
    fn visit(&mut self, node: Node<'t>) {
        match node.kind() {
            "function_declaration" if self.script && self.in_type() => return self.method(node),
            "function_declaration" | "function_expression" | "arrow_function" if self.script => {
                return self.function(node, None)
            }
            "component" if self.script => return self.component(node),
            "method_definition" if self.script => return self.method(node),
            "property_declaration" if self.script && self.in_type() => return self.property(node),
            "variable_declaration" if self.script && !self.in_type() => {
                let docstring = self.docstring(node);
                let variables = named(node)
                    .into_iter()
                    .filter(|child| child.kind() == "variable_declarator")
                    .map(|child| Task::Variable(child, docstring.clone()));
                return self.queue(variables);
            }
            "import_statement" | "include_statement" if self.script => self.import(node),
            "call_expression" => self.call(node),
            "new_expression" => self.instantiation(node),
            _ => {}
        }
        self.queue(named(node).into_iter().map(Task::Visit));
    }

    /// Handle one node of a function body or initializer. Only named
    /// functions and components become symbols here.
    fn body(&mut self, node: Node<'t>) {
        match node.kind() {
            "call_expression" => self.call(node),
            "new_expression" => self.instantiation(node),
            "component" if self.script => return self.component(node),
            "function_declaration" | "function_expression" | "arrow_function"
                if self.script && !matches!(self.name(node), "" | ANONYMOUS) =>
            {
                return self.function(node, None);
            }
            _ => {}
        }
        self.queue(named(node).into_iter().map(Task::Body));
    }

    /// Open a symbol, walk `body` inside it and close it again.
    fn enter(&mut self, scope: Scope, body: Option<Node<'t>>) {
        if let Some(body) = body {
            self.scopes.push(scope);
            self.queue([Task::Body(body), Task::Close].into_iter());
        }
    }

    /// Declare a function and walk its body. The body of an anonymous
    /// function belongs to the enclosing symbol.
    fn function(&mut self, node: Node<'t>, explicit: Option<String>) {
        let name = explicit.unwrap_or_else(|| {
            let name = self.name(node);
            let holder = node
                .parent()
                .filter(|parent| parent.kind() == "variable_declarator")
                .filter(|_| name == ANONYMOUS && is_function_value(node))
                .and_then(|parent| field(parent, "name"));
            holder.map_or(name, |holder| self.text(holder)).to_string()
        });
        if name == ANONYMOUS {
            self.tasks.extend(field(node, "body").map(Task::Body));
            return;
        }
        self.callable("function", &name, node);
    }

    /// Declare a method. Outside a component this is a plain function, except
    /// in object literals, where only the body counts.
    fn method(&mut self, node: Node<'t>) {
        if self.in_type() {
            let name = self.name(node);
            self.callable("method", name, node);
        } else if node.parent().is_some_and(|p| p.kind() == "object") {
            self.tasks.extend(field(node, "body").map(Task::Body));
        } else {
            self.function(node, None);
        }
    }

    fn callable(&mut self, kind: &str, name: &str, node: Node<'t>) {
        let extra = Extra {
            docstring: self.docstring(node),
            signature: field(node, "parameters").map(|p| self.text(p).to_string()),
            visibility: self.visibility(node),
            ..Extra::default()
        };
        if let Some(scope) = self.declare(kind, name, node, extra) {
            self.decorators(node, &scope.id);
            self.enter(scope, field(node, "body"));
        }
    }

    /// Declare a component or interface with its bases and members.
    fn component(&mut self, node: Node<'t>) {
        let interface = node.child(0).is_some_and(|c| c.kind() == "interface");
        let kind = if interface { "interface" } else { "class" };
        let extra = Extra {
            docstring: self.docstring(node),
            visibility: (!interface).then(|| self.visibility(node)).flatten(),
            ..Extra::default()
        };
        let Some(scope) = self.declare(kind, self.name(node), node, extra) else {
            return;
        };
        self.bases(node, &scope.id);
        if !interface {
            self.decorators(node, &scope.id);
        }
        self.scopes.push(scope);
        let members = named(field(node, "body").unwrap_or(node));
        let members = members.into_iter().map(Task::Visit);
        self.tasks.push(Task::Close);
        self.queue(members);
    }

    /// Reference what `extends` and `implements` attributes name.
    fn bases(&mut self, node: Node<'_>, id: &str) {
        for attribute in named(node) {
            if attribute.kind() != "component_attribute" {
                continue;
            }
            let (labels, values): (Vec<_>, Vec<_>) = named(attribute)
                .into_iter()
                .partition(|child| child.kind() == "identifier");
            let (Some(&label), Some(&value)) = (labels.first(), values.first()) else {
                continue;
            };
            let text = unquote(self.text(value), &['"', '\'']);
            match self.text(label).to_lowercase().as_str() {
                "extends" => self.reference_from(id, trim(text), "extends", value),
                "implements" => {
                    for name in text.split(',') {
                        self.reference_from(id, trim(name), "implements", value);
                    }
                }
                _ => {}
            }
        }
    }

    /// Declare a typed or shorthand property. `property name="svc"` has no
    /// name in the grammar and is dropped, as in the reference. The signature
    /// starts with the first child that is not an identifier.
    fn property(&mut self, node: Node<'_>) {
        let name = field(node, "name")
            .or_else(|| field(node, "property"))
            .or_else(|| child_of_kind(node, "identifier"));
        let Some(name) = name.map(|name| self.text(name)) else {
            return;
        };
        let prefix = named(node).into_iter().find(|c| c.kind() != "identifier");
        let prefix = prefix.map_or("", |prefix| self.text(prefix));
        let prefix = prefix
            .strip_prefix(':')
            .map_or(prefix, |rest| rest.trim_start_matches(is_space));
        let extra = Extra {
            docstring: self.docstring(node),
            signature: Some(match prefix {
                "" => name.to_string(),
                _ => format!("{prefix} {name}"),
            }),
            visibility: self.visibility(node),
            is_static: Some(false),
            ..Extra::default()
        };
        if let Some(scope) = self.declare("property", name, node, extra) {
            self.decorators(node, &scope.id);
        }
    }

    /// Declare an import or include and reference what it names.
    fn import(&mut self, node: Node<'_>) {
        let source = match node.kind() {
            "include_statement" => child_of_kind(node, "string"),
            _ => field(node, "source"),
        };
        let Some(source) = source else {
            return;
        };
        let module = if source.kind() == "import_path" {
            let parts: Vec<_> = named(source).into_iter().map(|p| self.text(p)).collect();
            parts.join(".")
        } else {
            unquote(self.text(source), &['"', '\'']).to_string()
        };
        let extra = Extra {
            signature: Some(trim(self.text(node)).to_string()),
            ..Extra::default()
        };
        if self.declare("import", &module, node, extra).is_some() {
            self.reference(&module, "imports", node);
        }
    }

    fn call(&mut self, node: Node<'_>) {
        if let Some(name) = self.callee(node) {
            self.reference(&name, "calls", node);
        }
    }

    fn instantiation(&mut self, node: Node<'_>) {
        let target = ["constructor", "type", "name"]
            .iter()
            .find_map(|name| field(node, name))
            .or_else(|| node.named_child(0));
        if let Some(target) = target {
            self.reference(last_segment(self.text(target)), "instantiates", node);
        }
    }

    /// What a call names. A simple receiver is kept, as is a CFScript scope
    /// such as `variables.svc`. Other receivers are dropped, and methods of
    /// literals give `None`.
    fn callee(&self, node: Node<'_>) -> Option<String> {
        let target = field(node, "function").or_else(|| node.named_child(0))?;
        let mut name = self.text(target).to_string();
        if target.kind() == "member_expression" {
            let property = field(target, "property").or_else(|| target.named_child(1))?;
            name = self.text(property).to_string();
            let receiver = field(target, "object")
                .or_else(|| field(target, "argument"))
                .or_else(|| target.named_child(0));
            if let Some(receiver) = receiver {
                let text = self.text(receiver);
                let keep = match receiver.kind() {
                    "string" | "template_string" | "number" | "regex" | "true" | "false"
                    | "null" | "undefined" | "array" | "object" => return None,
                    "identifier" => !matches!(text, "self" | "this" | "cls" | "super"),
                    "member_expression" => self.script && is_scoped_receiver(text),
                    _ => false,
                };
                if keep {
                    name = format!("{text}.{name}");
                }
            }
        }
        Some(match parenthesized_name(&name) {
            Some(inner) => inner.to_string(),
            None => name,
        })
    }

    /// Declare one variable. A function value makes it a function, and a
    /// destructuring pattern declares only RTK Query hooks.
    fn variable(&mut self, node: Node<'t>, docstring: Option<String>) {
        let Some(name_node) = field(node, "name") else {
            return;
        };
        let value = field(node, "value");
        if name_node.kind() == "array_pattern" {
            return;
        }
        if name_node.kind() == "object_pattern" {
            if value.is_some_and(|v| v.kind() == "identifier") {
                self.rtk_hooks(name_node);
            }
            return;
        }
        let name = self.text(name_node);
        if let Some(value) = value.filter(|v| is_function_value(*v)) {
            return self.function(value, None);
        }
        let signature = value
            .map(|value| clip(self.text(value), 100))
            .filter(|(text, _)| !text.is_empty())
            .map(|(text, full)| format!("= {text}{}", if full { "..." } else { "" }));
        let extra = Extra {
            docstring,
            signature,
            exported: Some(false),
            ..Extra::default()
        };
        if name.starts_with(|c: char| c.is_ascii_uppercase()) {
            if let Some(inner) = value.and_then(|value| self.react_wrapper(value)) {
                if let Some(scope) = self.declare("component", name, node, extra) {
                    self.enter(scope, inner.and_then(|inner| field(inner, "body")));
                }
                return;
            }
        }
        self.declare("variable", name, node, extra);
        if let Some(value) = value {
            self.initializer(name, value);
        }
    }

    /// Queue what a variable's value holds. Objects are not searched, except
    /// for the parts of an RTK Query API or a Vue store.
    fn initializer(&mut self, name: &str, value: Node<'t>) {
        let call = value.kind() == "call_expression";
        let mut tasks = Vec::new();
        if call {
            if let Some(endpoints) = self.rtk_endpoints(value) {
                // Endpoints that are present but unusable still hide the call.
                tasks.push(Vec::new());
                for (key, builder) in self.rtk_builders(endpoints) {
                    tasks.push(vec![Task::Endpoint(key, builder)]);
                }
            }
            if let Some(setup) = self.pinia_setup(value) {
                tasks.push(self.pinia_functions(setup));
            }
        }
        if call || value.kind() == "new_expression" {
            for collection in self.store_collections(value) {
                tasks.push(self.object_functions(collection));
            }
        }
        if self.vue_store && STORE_COLLECTIONS.contains(&name) {
            let object = match value.kind() {
                "object" => Some(value),
                "call_expression" => initializer_object(value, 0),
                _ => None,
            };
            if let Some(object) = object {
                tasks.push(self.object_functions(object));
            }
        }
        if !tasks.is_empty() {
            self.queue(tasks.into_iter().flatten().collect::<Vec<_>>().into_iter());
        } else if value.kind() != "object" {
            self.tasks.push(Task::Body(value));
        }
    }

    /// Function-valued members of an object literal, named by their keys.
    /// CFML's `key = value` members are a different node and do not count.
    fn object_functions(&self, object: Node<'t>) -> Vec<Task<'t>> {
        let mut tasks = Vec::new();
        for member in named(object) {
            let (key, function) = match member.kind() {
                "pair" => (
                    field(member, "key"),
                    field(member, "value").filter(|v| is_function_value(*v)),
                ),
                "method_definition" => (field(member, "name"), Some(member)),
                _ => continue,
            };
            if let (Some(key), Some(function)) = (key, function) {
                tasks.push(Task::Function(function, Some(self.key(key))));
            }
        }
        tasks
    }

    /// `Some` for a React wrapper such as `memo(...)`, holding the wrapped
    /// function if it is inline.
    fn react_wrapper(&self, value: Node<'t>) -> Option<Option<Node<'t>>> {
        if value.kind() != "call_expression" {
            return None;
        }
        let callee = self.text(field(value, "function")?);
        if callee
            .strip_prefix("styled")
            .is_some_and(|rest| !rest.starts_with(is_word))
        {
            return Some(None);
        }
        matches!(
            callee,
            "forwardRef" | "memo" | "React.forwardRef" | "React.memo"
        )
        .then(|| arguments(value).into_iter().find(|a| is_function_value(*a)))
    }

    /// Simple name of a call's or constructor's target.
    fn target_name(&self, target: Node<'_>) -> &'a str {
        match target.kind() {
            "identifier" => self.text(target),
            "member_expression" => self.text(field(target, "property").unwrap_or(target)),
            _ => "",
        }
    }

    fn rtk_hooks(&mut self, pattern: Node<'_>) {
        for binding in named(pattern) {
            let name = self.text(binding);
            if binding.kind() == "shorthand_property_identifier_pattern" && is_rtk_hook(name) {
                let extra = Extra {
                    signature: Some("= RTK Query generated hook".into()),
                    exported: Some(false),
                    ..Extra::default()
                };
                self.declare("function", name, binding, extra);
            }
        }
    }

    /// The object of endpoints an RTK Query API defines. The first usable
    /// `endpoints` member decides.
    fn rtk_endpoints(&self, call: Node<'t>) -> Option<Node<'t>> {
        let callee = self.target_name(field(call, "function")?);
        if !matches!(callee, "createApi" | "injectEndpoints") {
            return None;
        }
        let objects = arguments(call).into_iter().filter(|a| a.kind() == "object");
        let is_endpoints =
            |key: Option<Node<'_>>| key.is_some_and(|key| self.text(key) == "endpoints");
        objects
            .flat_map(named)
            .find_map(|member| match member.kind() {
                "pair" if is_endpoints(field(member, "key")) => {
                    field(member, "value").filter(|v| is_function_value(*v))
                }
                "method_definition" if is_endpoints(field(member, "name")) => Some(member),
                _ => None,
            })
            .and_then(returned_object)
    }

    /// Key and builder call of each endpoint.
    fn rtk_builders(&self, endpoints: Node<'t>) -> Vec<(Node<'t>, Node<'t>)> {
        named(endpoints)
            .into_iter()
            .filter(|member| member.kind() == "pair")
            .filter_map(|member| Some((field(member, "key")?, field(member, "value")?)))
            .filter(|(_, value)| {
                value.kind() == "call_expression"
                    && field(*value, "function").is_some_and(|callee| {
                        callee.kind() == "member_expression"
                            && matches!(
                                self.target_name(callee),
                                "query" | "mutation" | "infiniteQuery"
                            )
                    })
            })
            .collect()
    }

    /// Declare an endpoint by its handler, or by the whole builder call when
    /// no handler is written inline.
    fn endpoint(&mut self, key: Node<'_>, builder: Node<'t>) {
        let name = self.key(key);
        if let Some(handler) = self.rtk_handler(builder) {
            return self.function(handler, Some(name));
        }
        let extra = Extra {
            signature: Some(clip(self.text(builder), 80).0),
            ..Extra::default()
        };
        if let Some(scope) = self.declare("function", &name, builder, extra) {
            self.enter(scope, Some(builder));
        }
    }

    /// `queryFn`, else `query`, else the first function of the first object
    /// argument that has one. A repeated key keeps its last function.
    fn rtk_handler(&self, builder: Node<'t>) -> Option<Node<'t>> {
        let objects = arguments(builder)
            .into_iter()
            .filter(|a| a.kind() == "object");
        for object in objects {
            let mut functions = Vec::new();
            for member in named(object) {
                let (key, function) = match member.kind() {
                    "pair" => (
                        field(member, "key"),
                        field(member, "value").filter(|v| is_function_value(*v)),
                    ),
                    "method_definition" => (field(member, "name"), Some(member)),
                    _ => continue,
                };
                if let Some(function) = function {
                    functions.push((key.map_or("", |key| self.text(key)), function));
                }
            }
            let last = |name: &str| functions.iter().rfind(|(key, _)| *key == name);
            let handler = last("queryFn").or_else(|| last("query"));
            if let Some((_, function)) = handler.or(functions.first()) {
                return Some(*function);
            }
        }
        None
    }

    /// Block-bodied setup function of a Pinia store.
    fn pinia_setup(&self, call: Node<'t>) -> Option<Node<'t>> {
        let callee = field(call, "function")?;
        if callee.kind() != "identifier" || self.text(callee) != "defineStore" {
            return None;
        }
        arguments(call).into_iter().find_map(|argument| {
            let body = field(argument, "body").filter(|_| is_function_value(argument))?;
            (body.kind() == "statement_block").then_some(body)
        })
    }

    /// Functions declared directly in a Pinia setup body.
    fn pinia_functions(&self, body: Node<'t>) -> Vec<Task<'t>> {
        let mut functions = Vec::new();
        for statement in named(body) {
            match statement.kind() {
                "function_declaration" => functions.push(statement),
                "variable_declaration" => functions.extend(
                    named(statement)
                        .into_iter()
                        .filter(|child| child.kind() == "variable_declarator")
                        .filter_map(|child| field(child, "value"))
                        .filter(|value| is_function_value(*value)),
                ),
                _ => {}
            }
        }
        functions
            .into_iter()
            .map(|function| Task::Function(function, None))
            .collect()
    }

    /// Objects under `actions`, `mutations` and `getters` in a store call.
    fn store_collections(&self, call: Node<'t>) -> Vec<Node<'t>> {
        let callee = field(call, "function").or_else(|| field(call, "constructor"));
        let name = callee.map_or("", |callee| self.target_name(callee));
        if !matches!(name, "defineStore" | "createStore" | "Store") {
            return Vec::new();
        }
        arguments(call)
            .into_iter()
            .filter(|argument| argument.kind() == "object")
            .flat_map(named)
            .filter(|member| {
                member.kind() == "pair"
                    && field(*member, "key")
                        .is_some_and(|key| STORE_COLLECTIONS.contains(&self.text(key)))
            })
            .filter_map(|member| field(member, "value"))
            .filter(|value| value.kind() == "object")
            .collect()
    }

    fn run(&mut self, root: Node<'t>) {
        self.tasks.push(Task::Visit(root));
        while let Some(task) = self.tasks.pop() {
            match task {
                Task::Visit(node) => self.visit(node),
                Task::Body(node) => self.body(node),
                Task::Function(node, name) => self.function(node, name),
                Task::Variable(node, docstring) => self.variable(node, docstring),
                Task::Endpoint(key, builder) => self.endpoint(key, builder),
                Task::Close => {
                    self.scopes.pop();
                }
            }
        }
    }
}

/// Extract CFScript or a CFQuery body whose tree `root` was parsed from
/// exactly `source`. `language` is `cfscript` or `cfquery`.
pub(crate) fn extract(
    path: &str,
    source: &str,
    language: &str,
    root: Node<'_>,
) -> Result<Value, String> {
    if !matches!(language, "cfscript" | "cfquery") {
        return Err(format!("unsupported CFML dialect: {language}"));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": language, "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let store_words = [
        "defineStore",
        "createStore",
        "Vuex",
        "mutations",
        "actions",
        "getters",
        "namespaced",
    ];
    let mut extractor = Extractor {
        path,
        source,
        language,
        script: language == "cfscript",
        ascii: source.is_ascii(),
        vue_store: store_words
            .iter()
            .filter(|word| has_word(source, word))
            .nth(1)
            .is_some(),
        now,
        scopes: vec![Scope {
            id: file_id,
            name: None,
            is_type: false,
        }],
        tasks: Vec::new(),
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
    };
    extractor.run(root);

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

// Expected values, IDs included, were produced by the TypeScript extractor.
// The grammars are linked by build.rs, and the CFML wrapper is not involved.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, language: &str, source: &str) -> Value {
        let grammar = match language {
            "cfquery" => crate::cfquery_language(),
            _ => crate::cfscript_language(),
        };
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&grammar).unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error(), "{source}");
        let mut result = extract(path, source, language, tree.root_node()).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert, in order, "kind qualified-name range" for each symbol and
    /// "owner kind name position" for each reference. Containment must agree
    /// with the qualified name.
    fn check(language: &str, source: &str, symbols: &[&str], references: &[&str]) {
        let result = run("src/a.cfs", language, source);
        let nodes = result["nodes"].as_array().unwrap();
        let edges = result["edges"].as_array().unwrap();
        let text = |value: &Value| value.as_str().unwrap().to_string();
        let find = |id: &Value| nodes.iter().find(|n| n["id"] == *id).unwrap();
        let actual: Vec<_> = nodes[1..]
            .iter()
            .map(|n| {
                let (kind, name) = (text(&n["kind"]), text(&n["qualifiedName"]));
                let (line, column) = (&n["startLine"], &n["startColumn"]);
                let (last, end) = (&n["endLine"], &n["endColumn"]);
                format!("{kind} {name} {line}:{column}-{last}:{end}")
            })
            .collect();
        assert_eq!(actual, symbols, "{source}");
        assert_eq!(edges.len(), nodes.len() - 1);
        for (edge, node) in edges.iter().zip(&nodes[1..]) {
            assert_eq!(
                (&edge["kind"], &edge["target"]),
                (&json!("contains"), &node["id"])
            );
            let parent = find(&edge["source"]);
            let name = text(&node["name"]);
            let expected = match parent["kind"].as_str() {
                Some("file") => name,
                _ => format!("{}::{name}", text(&parent["qualifiedName"])),
            };
            assert_eq!(node["qualifiedName"], expected);
        }
        let actual: Vec<_> = result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let owner = text(&find(&r["fromNodeId"])["name"]);
                let (kind, name) = (text(&r["referenceKind"]), text(&r["referenceName"]));
                format!("{owner} {kind} {name} {}:{}", r["line"], r["column"])
            })
            .collect();
        assert_eq!(actual, references, "{source}");
    }

    /// Assert the optional properties of each symbol, in order.
    fn properties(source: &str, expected: &[Value]) {
        let result = run("src/a.cfs", "cfscript", source);
        let keys = [
            "docstring",
            "signature",
            "visibility",
            "isExported",
            "isStatic",
        ];
        let actual: Vec<_> = result["nodes"].as_array().unwrap()[1..]
            .iter()
            .map(|node| {
                let present = keys
                    .iter()
                    .filter_map(|key| Some((key.to_string(), node.get(*key)?.clone())));
                Value::from(present.collect::<crate::value::Map>())
            })
            .collect();
        assert_eq!(actual, expected, "{source}");
    }

    #[test]
    fn exact_shape() {
        assert_eq!(
            run(
                "src/a.cfs",
                "cfscript",
                r##"component {
  function save() { put(); }
}"##
            ),
            json!({"nodes":[{"id":"file:src/a.cfs","kind":"file","name":"a.cfs","qualifiedName":"src/a.cfs","filePath":"src/a.cfs","language":"cfscript","startLine":1,"endLine":3,"startColumn":0,"endColumn":0,"isExported":false},{"id":"class:066b174469bbb5aa322ab14cbbe3cffe","kind":"class","name":"<anonymous>","qualifiedName":"<anonymous>","filePath":"src/a.cfs","language":"cfscript","startLine":1,"endLine":3,"startColumn":0,"endColumn":1},{"id":"method:446a72af16b9cad8a17a8febd22d1abb","kind":"method","name":"save","qualifiedName":"<anonymous>::save","filePath":"src/a.cfs","language":"cfscript","startLine":2,"endLine":2,"startColumn":2,"endColumn":28,"signature":"()"}],"edges":[{"source":"file:src/a.cfs","target":"class:066b174469bbb5aa322ab14cbbe3cffe","kind":"contains"},{"source":"class:066b174469bbb5aa322ab14cbbe3cffe","target":"method:446a72af16b9cad8a17a8febd22d1abb","kind":"contains"}],"unresolvedReferences":[{"fromNodeId":"method:446a72af16b9cad8a17a8febd22d1abb","referenceName":"put","referenceKind":"calls","line":2,"column":20}],"errors":[],"durationMs":0})
        );
        assert_eq!(
            run("src/a.cfs", "cfquery", "SELECT #f()#"),
            json!({"nodes":[{"id":"file:src/a.cfs","kind":"file","name":"a.cfs","qualifiedName":"src/a.cfs","filePath":"src/a.cfs","language":"cfquery","startLine":1,"endLine":1,"startColumn":0,"endColumn":0,"isExported":false}],"edges":[],"unresolvedReferences":[{"fromNodeId":"file:src/a.cfs","referenceName":"f","referenceKind":"calls","line":1,"column":8}],"errors":[],"durationMs":0})
        );
    }

    #[test]
    fn components() {
        check(
            "cfscript",
            r##"/** Saves *users*. */
component extends="com.Base" implements="IFoo, ,IBar" output=false {
  // the svc
  property name="svc" type="Svc";
  property string title;
  property Foo bar default="x";
  var y = bar();
  variables.x = foo();
  static { z = q(); }
  /* go */
  private string function run(required string a, b="x") {
    variables.svc.save(a); this.go(); super.init(); svc.x.y(); LOCAL.a.b();
    return "#h()#";
  }
  remote function r() {}
  package function p() {}
  var f = function(i) { inner(i); };
}"##,
            &[
                "class <anonymous> 2:0-18:1",
                "property <anonymous>::title 5:2-5:24",
                "property <anonymous>::bar 6:2-6:31",
                "method <anonymous>::run 11:2-14:3",
                "method <anonymous>::r 15:2-15:24",
                "method <anonymous>::p 16:2-16:25",
                "function <anonymous>::f 17:10-17:35",
            ],
            &[
                "<anonymous> extends com.Base 2:18",
                "<anonymous> implements IFoo 2:40",
                "<anonymous> implements IBar 2:40",
                "<anonymous> calls bar 7:10",
                "<anonymous> calls foo 8:16",
                "<anonymous> calls q 9:15",
                "run calls variables.svc.save 12:4",
                "run calls go 12:27",
                "run calls init 12:38",
                "run calls y 12:52",
                "run calls LOCAL.a.b 12:63",
                "run calls h 13:13",
                "f calls inner 17:24",
            ],
        );
        properties(
            r##"/** Saves *users*. */
component extends="com.Base" implements="IFoo, ,IBar" output=false {
  // the svc
  property name="svc" type="Svc";
  property string title;
  property Foo bar default="x";
  var y = bar();
  variables.x = foo();
  static { z = q(); }
  /* go */
  private string function run(required string a, b="x") {
    variables.svc.save(a); this.go(); super.init(); svc.x.y(); LOCAL.a.b();
    return "#h()#";
  }
  remote function r() {}
  package function p() {}
  var f = function(i) { inner(i); };
}"##,
            &[
                json!({"docstring":"Saves *users*."}),
                json!({"signature":"title","isStatic":false}),
                json!({"signature":"default=\"x\" bar","isStatic":false}),
                json!({"docstring":"go","signature":"(required string a, b=\"x\")","visibility":"private"}),
                json!({"signature":"()","visibility":"public"}),
                json!({"signature":"()","visibility":"internal"}),
                json!({"signature":"(i)"}),
            ],
        );
        check(
            "cfscript",
            "function outer() { var x = 1; component { function m() { c(); } } }",
            &[
                "function outer 1:0-1:67",
                "class outer::<anonymous> 1:30-1:65",
                "method outer::<anonymous>::m 1:42-1:63",
            ],
            &["m calls c 1:57"],
        );
    }

    #[test]
    fn imports_and_interfaces() {
        check(
            "cfscript",
            r##"import com.foo.Bar;
import "java:java.util.List";
include "a/b.cfm";
interface extends="IBase" { public void function a(); }"##,
            &[
                "import com.foo.Bar 1:0-1:19",
                "import java:java.util.List 2:0-2:29",
                "import a/b.cfm 3:0-3:18",
                "interface <anonymous> 4:0-4:55",
                "method <anonymous>::a 4:28-4:53",
            ],
            &[
                "a.cfs imports com.foo.Bar 1:0",
                "a.cfs imports java:java.util.List 2:0",
                "a.cfs imports a/b.cfm 3:0",
                "<anonymous> extends IBase 4:18",
            ],
        );
        properties(
            r##"import com.foo.Bar;
import "java:java.util.List";
include "a/b.cfm";
interface extends="IBase" { public void function a(); }"##,
            &[
                json!({"signature":"import com.foo.Bar;"}),
                json!({"signature":"import \"java:java.util.List\";"}),
                json!({"signature":"include \"a/b.cfm\";"}),
                json!({}),
                json!({"signature":"()","visibility":"public"}),
            ],
        );
    }

    #[test]
    fn calls_in_functions() {
        check(
            "cfscript",
            r##"function f() {
  new com.foo.Bar(baz());
  new "a.B"();
  "x".len();
  [1].each(function(i) { inner(i); });
  function nested() { n(); }
  var g = () => deep();
  a().b();
  (h)();
}"##,
            &["function f 1:0-10:1", "function f::nested 6:2-6:28"],
            &[
                "f instantiates Bar 2:2",
                "f calls baz 2:18",
                r##"f instantiates B" 3:2"##,
                "f calls inner 5:25",
                "nested calls n 6:22",
                "f calls deep 7:16",
                "f calls b 8:2",
                "f calls a 8:2",
                "f calls h 9:2",
            ],
        );
        check(
            "cfscript",
            r##"x = { k: function() { z(); }, m() { w(); }, n = function() { v(); } };
(function() { i(); })();"##,
            &[],
            &[
                "a.cfs calls z 1:22",
                "a.cfs calls w 1:36",
                "a.cfs calls v 1:61",
                "a.cfs calls (function() { i(); }) 2:0",
                "a.cfs calls i 2:14",
            ],
        );
    }

    #[test]
    fn variables() {
        check(
            "cfscript",
            r##"// one
// two
var a = function(x) { q(); };
var b = 1, c = { k: function() { z(); } };
var d = e(1);
var s = "😀"; var t = u();
var long = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";"##,
            &[
                "function a 3:8-3:28",
                "variable b 4:4-4:9",
                "variable c 4:11-4:41",
                "variable d 5:4-5:12",
                "variable s 6:4-6:12",
                "variable t 6:18-6:25",
                "variable long 7:4-7:133",
            ],
            &["a calls q 3:22", "a.cfs calls e 5:8", "a.cfs calls u 6:22"],
        );
        properties(
            r##"// one
// two
var a = function(x) { q(); };
var b = 1, c = { k: function() { z(); } };
var d = e(1);
var s = "😀"; var t = u();
var long = "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";"##,
            &[
                json!({"docstring":"one\ntwo","signature":"(x)"}),
                json!({"signature":"= 1","isExported":false}),
                json!({"signature":"= { k: function() { z(); } }","isExported":false}),
                json!({"signature":"= e(1)","isExported":false}),
                json!({"signature":"= \"😀\"","isExported":false}),
                json!({"signature":"= u()","isExported":false}),
                json!({"signature":"= \"xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx...","isExported":false}),
            ],
        );
    }

    #[test]
    fn javascript_library_rules() {
        check(
            "cfscript",
            r##"var Card = memo(function() { draw(); });
var Box = styled(Base);
var low = memo(one);"##,
            &[
                "component Card 1:4-1:39",
                "component Box 2:4-2:22",
                "variable low 3:4-3:19",
            ],
            &["Card calls draw 1:29", "a.cfs calls memo 3:10"],
        );
        check(
            "cfscript",
            r##"var api = createApi({ endpoints: function(b) { return { getA: b.query({ query: function() { q(); } }), getB: b.mutation({ fn: make() }), "getC": b.query({ query() { m(); } }) }; } });
var none = createApi({ x: load() });"##,
            &[
                "variable api 1:4-1:182",
                "function getA 1:79-1:98",
                "function getB 1:109-1:135",
                "function getC 1:155-1:171",
                "variable none 2:4-2:35",
            ],
            &[
                "getA calls q 1:92",
                "getB calls b.mutation 1:109",
                "getB calls make 1:126",
                "getC calls m 1:165",
                "a.cfs calls createApi 2:11",
                "a.cfs calls load 2:26",
            ],
        );
        properties(
            r##"var api = createApi({ endpoints: function(b) { return { getA: b.query({ query: function() { q(); } }), getB: b.mutation({ fn: make() }), "getC": b.query({ query() { m(); } }) }; } });
var none = createApi({ x: load() });"##,
            &[
                json!({"signature":"= createApi({ endpoints: function(b) { return { getA: b.query({ query: function() { q(); } }), getB: b...","isExported":false}),
                json!({"signature":"()"}),
                json!({"signature":"b.mutation({ fn: make() })"}),
                json!({"signature":"()"}),
                json!({"signature":"= createApi({ x: load() })","isExported":false}),
            ],
        );
        check(
            "cfscript",
            r##"var s = defineStore("id", function() { var go = function() { run(); }; function stop() { halt(); } return { go: go }; });
var o = defineStore({ actions: { save: function() { put(); }, "load"() { get(); } }, state: skip() });
var actions = { ping: function() { pong(); }, eq = function() { no(); } };"##,
            &[
                "variable s 1:4-1:120",
                "function go 1:48-1:69",
                "function stop 1:71-1:98",
                "variable o 2:4-2:101",
                "function save 2:39-2:60",
                "function load 2:62-2:81",
                "variable actions 3:4-3:73",
                "function ping 3:22-3:44",
            ],
            &[
                "go calls run 1:61",
                "stop calls halt 1:89",
                "save calls put 2:52",
                "load calls get 2:73",
                "ping calls pong 3:35",
            ],
        );
        check(
            "cfscript",
            "var actions = { ping: function() { pong(); } };",
            &["variable actions 1:4-1:46"],
            &[],
        );
    }

    #[test]
    fn utf16_columns() {
        check(
            "cfscript",
            r##"x = "é😀"; b();"##,
            &[],
            &["a.cfs calls b 1:11"],
        );
        check("cfscript", "\u{feff}run();", &[], &["a.cfs calls run 1:1"]);
    }

    #[test]
    fn queries() {
        check(
            "cfquery",
            r##"SELECT * FROM t
WHERE id = #getUser().getId()# AND n = #variables.svc.q(a.b())# AND é = #fmt(x)#"##,
            &[],
            &[
                "a.cfs calls getId 2:12",
                "a.cfs calls getUser 2:12",
                "a.cfs calls q 2:40",
                "a.cfs calls a.b 2:56",
                "a.cfs calls fmt 2:73",
            ],
        );
        check(
            "cfquery",
            "SELECT #new com.Foo(bar()).z()# FROM t",
            &[],
            &[
                "a.cfs calls z 1:8",
                "a.cfs instantiates Foo 1:8",
                "a.cfs calls bar 1:20",
            ],
        );
    }

    #[test]
    fn deep_nesting_does_not_overflow() {
        let source = format!("x = {}f();", "f() + ".repeat(19_999));
        let result = run("src/a.cfs", "cfscript", &source);
        let references = result["unresolvedReferences"].as_array().unwrap();
        assert_eq!(references.len(), 20_000);
    }

    #[test]
    fn small_rules() {
        assert_eq!(clean_comment("/** a\n * b\n */"), "a\nb");
        assert_eq!(last_segment("ns::Foo<T.U>"), "Foo");
        assert!(is_rtk_hook("useGetAQuery") && !is_rtk_hook("useQuery"));
        assert!(is_scoped_receiver("LOCAL.a") && !is_scoped_receiver("local.a.b"));
        assert!(has_word("x Vuex.y", "Vuex") && !has_word("myVuex", "Vuex"));
        assert_eq!(clip("a😀b", 2), ("a\u{FFFD}".to_string(), true));
    }
}
