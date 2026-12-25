// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Every written name that can mean a type, function, class or module of the project:
//! type annotations and arguments, values that are passed on, members that are read, and
//! the module of an import. The walker reports only some of them as references.
use super::{
    lookup,
    shape::{self, Decl, Shapes},
    Scope,
};
use crate::trees::Fields;
use std::collections::HashSet;
use tree_sitter::Node;

/// Node of the name, kind of the reference, name and shape.
pub(super) type Found<'a> = (Node<'a>, &'static str, &'a str, String);

/// The nodes that `Uses` reads, in the order of the file, each with its scope and parent.
#[derive(Default)]
pub(super) struct Names<'a>(Vec<(usize, Node<'a>, Node<'a>)>);

impl<'a> Names<'a> {
    pub fn add(&mut self, kind: &str, scope: usize, node: Node<'a>, parent: Node<'a>) {
        if matches!(
            kind,
            "type_identifier"
                | "identifier"
                | "shorthand_property_identifier"
                | "member_expression"
                | "import_statement"
                | "export_statement"
                | "import_require_clause"
                | "call_expression"
        ) {
            self.0.push((scope, node, parent));
        }
    }

    pub fn leaf(&mut self, scope: usize, node: Node<'a>, parent: Node<'a>) {
        if node.is_named() {
            self.add(node.kind(), scope, node, parent);
        }
    }
}

pub(super) struct Uses<'s, 'a> {
    pub source: &'a str,
    pub scopes: &'s [Scope<'a>],
    /// Starts of type names that a type parameter or nested type declares.
    pub nested: HashSet<usize>,
    /// Names that an import of this file binds.
    imports: HashSet<&'a str>,
    /// Types and namespaces of the file. A value with such a name is the namespace.
    types: HashSet<&'a str>,
    found: Vec<Found<'a>>,
}

fn field<'a>(node: Node<'a>, name: &'static str) -> Option<Node<'a>> {
    node.field(name)
}

/// Text of a string literal without escapes.
fn literal<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let text = node.named_child(0)?;
    (node.kind() == "string" && node.named_child_count() == 1 && text.kind() == "string_fragment")
        .then(|| &source[text.byte_range()])
}

/// Whether an identifier declares a name, or is a key.
fn binds(node: Node<'_>, parent: Node<'_>) -> bool {
    let is = |name: &'static str| field(parent, name).is_some_and(|n| n.id() == node.id());
    match parent.kind() {
        "assignment_pattern" | "object_assignment_pattern" | "for_in_statement" => is("left"),
        "arrow_function" | "catch_clause" => is("parameter"),
        "required_parameter" | "optional_parameter" => is("pattern") || is("name"),
        "variable_declarator"
        | "function_declaration"
        | "function_expression"
        | "generator_function"
        | "generator_function_declaration"
        | "function_signature"
        | "enum_declaration"
        | "class"
        | "class_declaration"
        | "internal_module"
        | "module"
        | "type_predicate"
        | "index_signature" => is("name"),
        "formal_parameters"
        | "array_pattern"
        | "object_pattern"
        | "rest_pattern"
        | "pair_pattern"
        | "import_clause"
        | "import_specifier"
        | "namespace_import"
        | "import_require_clause"
        | "export_specifier"
        | "namespace_export"
        | "nested_type_identifier"
        | "nested_identifier"
        | "labeled_statement"
        | "break_statement"
        | "continue_statement"
        | "asserts"
        | "import_alias" => true,
        _ => false,
    }
}

impl<'s, 'a> Uses<'s, 'a> {
    pub fn new(source: &'a str, scopes: &'s [Scope<'a>], nested: HashSet<usize>) -> Self {
        Self {
            source,
            scopes,
            nested,
            imports: HashSet::new(),
            types: HashSet::new(),
            found: Vec::new(),
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        &self.source[node.byte_range()]
    }

    fn import(&mut self, statement: Node<'a>) {
        let mut pending = vec![statement];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "import_specifier" => {
                    let name = field(node, "alias").or_else(|| field(node, "name"));
                    self.imports.extend(name.map(|n| self.text(n)));
                }
                "identifier" => {
                    self.imports.insert(self.text(node));
                }
                _ => pending.extend(node.named_children(&mut node.walk())),
            }
        }
    }

    fn module(&mut self, node: Node<'a>) {
        if let Some(spec) = literal(node, self.source) {
            let shape = format!("[\"im\",{}]", shape::quote(spec));
            self.found.push((node, "imports", spec, shape));
        }
    }

    /// The value that a name stands for. Variables without a function have no use here.
    fn value(&mut self, scope: usize, node: Node<'a>) {
        let name = self.text(node);
        let shape = match lookup(self.scopes, scope, name) {
            None if self.types.contains(name) => format!("[\"y\",{}]", shape::quote(name)),
            None if !self.imports.contains(name) => return,
            None => format!("[\"v\",{}]", shape::quote(name)),
            Some((at, _)) => {
                let decl = self.scopes[at].names.get(name);
                let plain = match decl {
                    Some(Decl::Value(node, _)) => field(*node, "value").is_none_or(|v| {
                        !matches!(v.kind(), "arrow_function" | "function_expression")
                    }),
                    Some(Decl::Element(_)) | None => true,
                    _ => false,
                };
                if plain {
                    return;
                }
                if at == 0 {
                    format!("[\"v\",{}]", shape::quote(name))
                } else {
                    match decl {
                        Some(Decl::Class(node)) => shape::place("c", name, *node),
                        Some(Decl::Function(node) | Decl::Value(node, _)) => {
                            shape::place("f", name, *node)
                        }
                        _ => return,
                    }
                }
            }
        };
        self.found.push((node, "references", name, shape));
    }

    /// Whether the first name of `a.b.c` is known in this file.
    fn rooted(&self, scope: usize, mut node: Node<'a>) -> bool {
        loop {
            let inner = match node.kind() {
                "member_expression" | "subscript_expression" => field(node, "object"),
                "call_expression" => field(node, "function"),
                "new_expression" => field(node, "constructor"),
                "parenthesized_expression"
                | "non_null_expression"
                | "await_expression"
                | "as_expression"
                | "satisfies_expression" => node.named_child(0),
                "this" | "super" => return true,
                "identifier" => {
                    let name = self.text(node);
                    return self.imports.contains(name)
                        || lookup(self.scopes, scope, name).is_some();
                }
                _ => None,
            };
            let Some(inner) = inner else { return false };
            node = inner;
        }
    }

    fn visit(
        &mut self,
        scope: usize,
        node: Node<'a>,
        parent: Node<'a>,
        shapes: &mut Shapes<'s, 'a>,
    ) {
        let callee = |node: Node<'_>| {
            let name = match parent.kind() {
                "call_expression" => "function",
                "new_expression" => "constructor",
                _ => return false,
            };
            field(parent, name).is_some_and(|n| n.id() == node.id())
        };
        match node.kind() {
            "type_identifier" => {
                let declares = parent.kind() == "nested_type_identifier"
                    || field(parent, "name").is_some_and(|n| n.id() == node.id())
                        && (parent.kind().ends_with("_declaration")
                            || matches!(parent.kind(), "class" | "type_parameter"));
                if !declares && !self.nested.contains(&node.start_byte()) {
                    let name = self.text(node);
                    let shape = format!("[\"y\",{}]", shape::quote(name));
                    self.found.push((node, "references", name, shape));
                }
            }
            "identifier" if !callee(node) && !binds(node, parent) => {
                // `<div>` is an element of the page, `<View>` a component.
                let tag = parent.kind().starts_with("jsx_");
                if !tag
                    || !self
                        .text(node)
                        .starts_with(|c: char| c.is_ascii_lowercase())
                {
                    self.value(scope, node);
                }
            }
            "shorthand_property_identifier" => self.value(scope, node),
            "member_expression" if !callee(node) && self.rooted(scope, node) => {
                if let Some((name, shape)) = shapes.read(scope, node) {
                    self.found.push((node, "references", name, shape));
                }
            }
            "import_statement" | "export_statement" | "import_require_clause" => {
                if let Some(spec) = field(node, "source") {
                    self.module(spec);
                }
            }
            "call_expression" => {
                let loads = field(node, "function").is_some_and(|f| {
                    f.kind() == "import"
                        || self.text(f) == "require"
                            && lookup(self.scopes, scope, "require").is_none()
                });
                if let Some(first) = field(node, "arguments")
                    .filter(|_| loads)
                    .and_then(|list| list.named_child(0))
                {
                    let kind = first.kind();
                    let text = matches!(kind, "string" | "template_string")
                        && first
                            .named_children(&mut first.walk())
                            .all(|n| n.kind() != "template_substitution");
                    if text {
                        self.module(first);
                    } else {
                        // The name is known only at run time.
                        let load = field(node, "function").map_or("", |f| self.text(f));
                        self.found.push((node, "runtime", load, String::new()));
                    }
                }
            }
            _ => {}
        }
    }

    pub fn collect(
        mut self,
        root: Node<'a>,
        names: Names<'a>,
        shapes: &mut Shapes<'s, 'a>,
    ) -> Vec<Found<'a>> {
        for statement in root.named_children(&mut root.walk()) {
            if statement.kind() == "import_statement" {
                self.import(statement);
            }
            let own = match statement.kind() {
                "export_statement" => field(statement, "declaration").unwrap_or(statement),
                _ => statement,
            };
            if matches!(
                own.kind(),
                "interface_declaration" | "type_alias_declaration"
            ) {
                self.types.extend(field(own, "name").map(|n| self.text(n)));
            }
        }
        for (scope, node, parent) in names.0 {
            self.visit(scope, node, parent, shapes);
        }
        self.found
    }
}
