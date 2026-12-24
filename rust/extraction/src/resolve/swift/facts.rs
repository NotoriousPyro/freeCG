// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations and typed expressions of a Swift file, see `nominal::build`.

use super::super::csharp::nominal::build::{
    child, children, fields, has, parse, Builder, OPTIONAL, VARIADIC,
};
use crate::value::{json, Value};
use tree_sitter::Node;

pub(super) fn annotate(file: &mut Value, src: &str) {
    // The grammar loses functions with this default value. Positions stay the same.
    let src = &src.replace("#_sourceLocation", "__sourceLocation");
    let Some(tree) = parse("swift", src) else {
        return;
    };
    let mut reader = Reader {
        b: Builder::new(src),
        class: None,
        fixed: false,
        awaits: false,
        hidden: false,
        returns: Vec::new(),
        uses: Vec::new(),
    };
    reader.statements(&every(tree.root_node()));
    let uses = std::mem::take(&mut reader.uses);
    reader.b.finish(file);
    file["nominal"]["uses"] = uses.into();
}

struct Reader<'s> {
    b: Builder<'s>,
    /// Innermost type declaration.
    class: Option<usize>,
    /// In a static member, where `self` is the type.
    fixed: bool,
    /// Inside an `await`.
    awaits: bool,
    /// In a private extension.
    hidden: bool,
    /// Expected type and results of the functions around the current node.
    returns: Vec<(usize, Vec<usize>)>,
    /// Imported modules, and whether they are passed on.
    uses: Vec<Value>,
}

/// All children, also the unnamed ones, without comments.
fn every<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut walk = node.walk();
    let all = node.children(&mut walk);
    all.filter(|n| !n.kind().ends_with("comment")).collect()
}

/// Children with their field names.
fn named<'t>(node: Node<'t>) -> Vec<(&'static str, Node<'t>)> {
    let mut walk = node.walk();
    let mut found = Vec::new();
    let mut more = walk.goto_first_child();
    while more {
        if !walk.node().kind().ends_with("comment") {
            found.push((walk.field_name().unwrap_or(""), walk.node()));
        }
        more = walk.goto_next_sibling();
    }
    found
}

/// Whether a closure has an `await` of its own.
fn waits(node: Node<'_>) -> bool {
    children(node)
        .into_iter()
        .any(|n| n.kind() == "await_expression" || n.kind() != "lambda_literal" && waits(n))
}

fn is_type(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "user_type"
            | "optional_type"
            | "array_type"
            | "dictionary_type"
            | "tuple_type"
            | "function_type"
            | "opaque_type"
            | "existential_type"
            | "protocol_composition_type"
            | "metatype"
    )
}

/// An expression that continues another one.
fn is_link(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "call_expression" | "navigation_expression" | "postfix_expression" | "prefix_expression"
    )
}

/// Whether `?` occurs in a chain, which makes its result optional.
fn optional(node: Node<'_>) -> bool {
    is_link(node)
        && node.kind() != "prefix_expression"
        && (node.kind() == "navigation_expression" && has(node, "?")
            || node.kind() == "postfix_expression" && has(node, "?")
            || node.kind() != "postfix_expression" && node.named_child(0).is_some_and(optional))
}

impl<'s> Reader<'s> {
    fn standard(&mut self, name: &str, args: &[usize]) -> usize {
        self.b.add(json!(["S", name, args]))
    }

    fn instance(&mut self, name: &str, args: &[usize]) -> usize {
        let ty = self.standard(name, args);
        self.b.value(ty)
    }

    /// A literal, which also stands for other types.
    fn literal(&mut self, name: &str, args: &[usize]) -> usize {
        let ty = self.standard(name, args);
        self.b.add(json!(["lit", ty, name]))
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!([operation, row])),
        }
    }

    /// An optional value.
    fn maybe(&mut self, row: usize) -> usize {
        let ty = self.wrap("?", row);
        self.b.value(ty)
    }

    fn known(&mut self, rows: Vec<usize>) -> usize {
        let rows: Vec<_> = rows.into_iter().filter(|r| *r != 0).collect();
        match rows[..] {
            [] => 0,
            [only] => only,
            _ => self.b.add(json!(["U", rows])),
        }
    }

    fn component(&mut self, row: usize, at: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!(["()", row, at])),
        }
    }

    fn member_of(&mut self, owner: usize, name: &str) -> usize {
        match owner {
            0 => 0,
            _ => self.b.add(json!(["M", owner, name, null, self.b.def])),
        }
    }

    fn this(&mut self) -> usize {
        let Some(class) = self.class else {
            return 0;
        };
        let own = self.b.add(json!(["this", class]));
        match self.fixed {
            true => self.b.add(json!(["#", own])),
            false => own,
        }
    }

    fn declare(&mut self, name: Node<'_>, row: usize) {
        let text = self.b.text(name);
        if text != "_" && text != "self" {
            self.b.env.push((text, row));
        }
    }

    fn inside<T>(&mut self, def: usize, run: impl FnOnce(&mut Self) -> T) -> T {
        let (outer, depth) = (self.b.def.replace(def), self.b.env.len());
        let result = run(self);
        self.b.def = outer;
        self.b.env.truncate(depth);
        result
    }

    fn block<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let depth = self.b.env.len();
        let result = run(self);
        self.b.env.truncate(depth);
        result
    }

    // Types

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "user_type" => {
                let parts = children(node);
                let mut args = Vec::new();
                let mut path = Vec::new();
                let mut row = 0;
                let count = parts
                    .iter()
                    .filter(|n| n.kind() == "type_identifier")
                    .count();
                for part in parts {
                    if part.kind() == "type_arguments" {
                        let own = children(part);
                        args = own
                            .into_iter()
                            .filter(|n| is_type(*n))
                            .map(|n| self.ty(n))
                            .collect();
                        if path.len() == count {
                            row = self.b.add(json!(["T", self.b.def, path.join("."), args]));
                        }
                        continue;
                    }
                    let name = self.b.text(part);
                    path.push(name);
                    row = match (&path[..], name) {
                        (["Self"], _) => {
                            let own = self.class.map(|c| self.b.add(json!(["this", c])));
                            own.map_or(0, |own| self.b.add(json!(["#", own])))
                        }
                        ([_, .., _], "Type" | "Protocol") => self.standard("Metatype", &[row]),
                        (["Void"], _) => self.standard("Void", &[]),
                        _ => self.b.add(json!(["T", self.b.def, path.join("."), []])),
                    };
                    self.b.site(part, "name", name)(&mut self.b, row);
                }
                if matches!((&path[..], &args[..]), (["Optional"], [_])) {
                    return self.wrap("?", args[0]);
                }
                row
            }
            "optional_type" => {
                let own = children(node).into_iter().find(|n| is_type(*n));
                let row = own.map_or(0, |n| self.ty(n));
                self.wrap("?", row)
            }
            "array_type" | "dictionary_type" => {
                let own = children(node).into_iter().filter(|n| is_type(*n));
                let args: Vec<_> = own.map(|n| self.ty(n)).collect();
                let name = if node.kind() == "array_type" {
                    "Array"
                } else {
                    "Dictionary"
                };
                self.standard(name, &args)
            }
            "tuple_type" => {
                let (types, names) = self.elements(node);
                match types[..] {
                    [] => self.standard("Void", &[]),
                    [only] => only,
                    _ => self.b.add(json!(["(", types, names])),
                }
            }
            "function_type" => {
                let types =
                    node.child_by_field_name("params")
                        .map_or(vec![], |list| match list.kind() {
                            "tuple_type" => self.elements(list).0,
                            _ => vec![self.ty(list)],
                        });
                let result = children(node).pop().map_or(0, |n| self.ty(n));
                match every(node)
                    .iter()
                    .any(|n| n.kind() == "async" || self.b.text(*n) == "async")
                {
                    true => self.b.add(json!(["K", types, result, true])),
                    false => self.b.add(json!(["K", types, result])),
                }
            }
            "metatype" => {
                let own = children(node).into_iter().find(|n| is_type(*n));
                let row = own.map_or(0, |n| self.ty(n));
                self.standard("Metatype", &[row])
            }
            _ => {
                // `some P`, `P & Q`, annotations. The first one stands for all.
                let own = children(node).into_iter().filter(|n| {
                    is_type(*n) || matches!(n.kind(), "type_annotation" | "tuple_type_item")
                });
                let rows: Vec<_> = own.map(|n| self.ty(n)).collect();
                rows.first().copied().unwrap_or(0)
            }
        }
    }

    fn elements(&mut self, list: Node<'_>) -> (Vec<usize>, Vec<&'s str>) {
        let (mut types, mut names) = (Vec::new(), Vec::new());
        for item in children(list) {
            if item.kind() == "tuple_type_item" {
                names.push(child(item, "simple_identifier").map_or("", |n| self.b.text(n)));
                types.push(self.ty(item));
            } else if is_type(item) {
                names.push("");
                types.push(self.ty(item));
            }
        }
        (types, names)
    }

    fn typed(&mut self, node: Node<'_>) -> usize {
        child(node, "type_annotation").map_or(0, |n| self.ty(n))
    }

    // Declarations

    fn private(&self, node: Node<'_>) -> bool {
        self.hidden
            || child(node, "modifiers")
                .into_iter()
                .flat_map(children)
                .any(|n| {
                    n.kind() == "visibility_modifier" && {
                        let text = self.b.text(n);
                        text.contains("private") && !text.contains("(set)")
                    }
                })
    }

    fn is_static(&self, node: Node<'_>) -> bool {
        let own = child(node, "modifiers").into_iter().flat_map(children);
        own.into_iter().any(|n| {
            n.kind() == "property_modifier" && matches!(self.b.text(n), "static" | "class")
        })
    }

    fn is_override(&self, node: Node<'_>) -> bool {
        let own = child(node, "modifiers").into_iter().flat_map(children);
        own.into_iter().any(|n| self.b.text(n) == "override")
    }

    fn define(&mut self, name: &str, kind: &str, node: Node<'_>) -> usize {
        let def = self.b.define(name, kind, node);
        if self.private(node) {
            self.b.defs[def]["f"] = true.into();
        }
        if self.is_override(node) {
            self.b.defs[def]["o"] = true.into();
        }
        def
    }

    fn attributes(&mut self, node: Node<'_>) {
        let own = child(node, "modifiers").map_or(vec![], children);
        for item in own.into_iter().chain(children(node)) {
            if item.kind() != "attribute" {
                continue;
            }
            // `@Option(name: .long) var x = 1` calls `Option(wrappedValue: 1, name: .long)`.
            let call = self.b.reserve();
            let (mut ty, mut label) = (0, None);
            let (mut rows, mut labels) = (vec![], vec![]);
            if node.child_by_field_name("value").is_some() {
                rows.push(0);
                labels.push(Some("wrappedValue"));
            }
            let parts = every(item);
            for (at, part) in parts.iter().enumerate() {
                if part.kind() == "user_type" {
                    ty = self.ty(*part);
                    let name = children(*part)
                        .into_iter()
                        .rfind(|n| n.kind() == "type_identifier");
                    let name = name.map_or("", |n| self.b.text(n));
                    self.b.site(item, "name", name)(&mut self.b, ty);
                } else if parts.get(at + 1).is_some_and(|n| n.kind() == ":") {
                    label = Some(self.b.text(*part));
                } else if part.is_named() {
                    let expected = self.b.add(json!(["X", call, rows.len()]));
                    rows.push(self.visit(*part, expected));
                    labels.push(label.take());
                }
            }
            self.b.rows[call] = json!(["C", ty, rows, labels, []]);
        }
    }

    /// Generic parameters with the constraints of a `where` clause.
    fn generics(&mut self, def: usize, node: Node<'_>) {
        let list = child(node, "type_parameters").map_or(vec![], children);
        let list: Vec<_> = list
            .into_iter()
            .filter(|n| n.kind() == "type_parameter")
            .collect();
        let mut own = self.b.defs[def]["g"]
            .as_array()
            .map(<[Value]>::to_vec)
            .unwrap_or_default();
        for item in &list {
            let name = child(*item, "type_identifier").map_or("", |n| self.b.text(n));
            own.push(json!([name, [], false]));
        }
        self.b.defs[def]["g"] = own.into();
        for item in list {
            let name = child(item, "type_identifier").map_or("", |n| self.b.text(n));
            for bound in children(item).into_iter().filter(|n| is_type(*n)) {
                self.bounds(def, name, bound);
            }
        }
        for item in child(node, "type_constraints").map_or(vec![], children) {
            if let Some(own) = child(item, "equality_constraint") {
                let name = own.child_by_field_name("constrained_type");
                let ty = children(own).into_iter().find(|n| is_type(*n));
                if let (Some("Self"), Some(ty)) = (name.map(|n| self.b.text(n)), ty) {
                    self.b.defs[def]["w"] = self.ty(ty).into();
                }
            }
            let Some(own) = child(item, "inheritance_constraint") else {
                continue;
            };
            let name = own.child_by_field_name("constrained_type");
            let name = name.map_or("", |n| self.b.text(n));
            if let Some(bound) = children(own).into_iter().find(|n| is_type(*n)) {
                self.bounds(def, name, bound);
            }
        }
    }

    fn bounds(&mut self, def: usize, name: &str, ty: Node<'_>) {
        if ty.kind() == "protocol_composition_type" {
            for part in children(ty) {
                self.bounds(def, name, part);
            }
            return;
        }
        let row = self.ty(ty);
        let own = self.b.defs[def]["g"].as_array_mut();
        if let Some(own) = own.into_iter().flatten().find(|g| g[0] == name) {
            if let Some(bounds) = own[1].as_array_mut().filter(|_| row != 0) {
                bounds.push(row.into());
            }
        }
    }

    fn class(&mut self, node: Node<'_>) {
        let kind = node
            .child_by_field_name("declaration_kind")
            .map_or("", |n| n.kind());
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let kind = match kind {
            "struct" | "enum" => kind,
            "extension" => "ext",
            "protocol" => "interface",
            _ => "class",
        };
        self.attributes(node);
        let text = match name.kind() {
            "user_type" => children(name)
                .into_iter()
                .rfind(|n| n.kind() == "type_identifier")
                .map_or("", |n| self.b.text(n)),
            _ => self.b.text(name),
        };
        let def = self.define(text, kind, node);
        if kind == "ext" {
            let row = self.ty(name);
            self.b.defs[def]["e"] = row.into();
        }
        let private = kind == "ext" && self.private(node);
        let env = std::mem::take(&mut self.b.env);
        let class = self.class.replace(def);
        let fixed = std::mem::take(&mut self.fixed);
        let hidden = std::mem::replace(&mut self.hidden, private);
        let returns = std::mem::take(&mut self.returns);
        self.inside(def, |r| {
            let body = node.child_by_field_name("body").map_or(vec![], every);
            let own = body
                .iter()
                .filter(|n| n.kind() == "associatedtype_declaration");
            let own: Vec<_> = own.copied().collect();
            // The associated types of a protocol act like its generic parameters.
            let names: Vec<_> = own
                .iter()
                .filter_map(|n| n.child_by_field_name("name"))
                .map(|n| json!([r.b.text(n), [], false]))
                .collect();
            r.b.defs[def]["g"] = names.into();
            r.generics(def, node);
            for item in own {
                let name = item.child_by_field_name("name").map_or("", |n| r.b.text(n));
                let end = every(item).into_iter().take_while(|n| n.kind() != "=");
                let bounds: Vec<_> = end.filter(|n| is_type(*n)).collect();
                for bound in bounds {
                    r.bounds(def, name, bound);
                }
            }
            let mut bases = Vec::new();
            for item in children(node) {
                if item.kind() == "inheritance_specifier" {
                    let own = children(item).into_iter().find(|n| is_type(*n));
                    bases.push(own.map_or(0, |n| r.ty(n)));
                }
            }
            bases.retain(|b| *b != 0);
            r.b.defs[def]["b"] = bases.into();
            r.statements(&body);
        });
        self.class = class;
        self.b.env = env;
        self.fixed = fixed;
        self.hidden = hidden;
        self.returns = returns;
    }

    /// Parameters as facts. Their names become local.
    fn parameters(&mut self, node: Node<'_>, labelled: bool) -> Vec<Value> {
        let mut found: Vec<Value> = Vec::new();
        let mut row = 0;
        for (field, item) in named(node) {
            if item.kind() == "=" {
                if let Some(last) = found.last_mut() {
                    last[2] = (last[2].as_u64().unwrap_or_default() | OPTIONAL).into();
                }
            }
            if field == "default_value" {
                self.visit(item, row);
            }
            if item.kind() != "parameter" {
                continue;
            }
            let own = children(item);
            let names: Vec<_> = own
                .iter()
                .filter(|n| n.kind() == "simple_identifier")
                .collect();
            let Some(name) = names.last() else {
                continue;
            };
            let label = match (names.len(), labelled) {
                (1, false) => "_",
                _ => self.b.text(*names[0]),
            };
            let written = own.iter().find(|n| is_type(**n));
            let mut ty = written.map_or(0, |n| self.ty(*n));
            let mut flags = 0;
            // The caller writes only the result of an `@autoclosure`.
            let change = child(item, "parameter_modifiers").map_or("", |n| self.b.text(n));
            let mut inner = ty;
            if change.contains("autoclosure") && self.b.rows[ty][0] == "K" {
                inner = self.b.rows[ty][2].as_u64().unwrap_or_default() as usize;
            }
            if has(item, "...") {
                flags = VARIADIC;
                ty = self.standard("Array", &[ty]);
            }
            let given = if inner == 0 || flags != 0 { ty } else { inner };
            found.push(json!([self.b.text(**name), given, flags, label]));
            row = self.b.value(ty);
            self.declare(**name, row);
        }
        found
    }

    fn function(&mut self, node: Node<'_>) {
        self.attributes(node);
        let name = node
            .child_by_field_name("name")
            .map_or("", |n| self.b.text(n));
        let (name, kind) = match (node.kind(), self.class) {
            ("init_declaration", _) => ("init".to_owned(), "ctor"),
            ("subscript_declaration", _) => ("[]".to_owned(), "method"),
            _ if !name.starts_with(|c: char| c.is_alphanumeric() || c == '_') => (
                format!("op{name}"),
                if self.class.is_some() {
                    "method"
                } else {
                    "func"
                },
            ),
            (_, Some(class)) if self.b.def == Some(class) => (name.to_owned(), "method"),
            _ => (name.to_owned(), "func"),
        };
        let local = kind == "func" && self.b.def.is_some() && self.b.def != self.class;
        let def = self.define(&name, kind, node);
        if local {
            let row = self.b.add(json!(["D", def]));
            if let Some(name) = node.child_by_field_name("name") {
                self.declare(name, row);
            }
        }
        let fixed = self.is_static(node);
        self.b.defs[def]["s"] = fixed.into();
        let abstract_ = !has(node, "function_body")
            && !has(node, "computed_property")
            && self
                .class
                .is_some_and(|c| self.b.defs[c]["k"] == "interface");
        if abstract_ {
            self.b.defs[def]["q"] = true.into();
        }
        if has(node, "async") {
            self.b.defs[def]["y"] = true.into();
        }
        let result = children(node).into_iter().rfind(|n| is_type(*n));
        if result.is_some_and(|n| self.b.text(n) == "Self") {
            self.b.defs[def]["v"] = true.into();
        }
        let marks = child(node, "modifiers").map_or("", |n| self.b.text(n));
        if marks.contains("_disfavoredOverload") {
            self.b.defs[def]["z"] = true.into();
        }
        let outer = self.fixed;
        self.fixed = fixed || local && outer;
        self.inside(def, |r| {
            r.generics(def, node);
            let list = r.parameters(node, kind != "method" || name != "[]");
            r.b.defs[def]["a"] = list.into();
            let nodes = every(node);
            let arrow = nodes.iter().position(|n| n.kind() == "->");
            let result = arrow.and_then(|at| nodes.get(at + 1));
            let result = match result {
                Some(ty) => r.ty(*ty),
                None if kind == "ctor" => 0,
                None => r.standard("Void", &[]),
            };
            r.b.defs[def]["r"] = result.into();
            let value = r.b.value(result);
            if let Some(body) = child(node, "function_body") {
                r.body(child(body, "statements"), value);
            }
            if let Some(body) = child(node, "computed_property") {
                r.accessors(body, value);
            }
        });
        self.fixed = outer;
    }

    /// Statements of a function with this result. A single expression is the result.
    fn body(&mut self, statements: Option<Node<'_>>, expected: usize) -> Vec<usize> {
        self.returns.push((expected, vec![]));
        let nodes = statements.map_or(vec![], every);
        let own = self.block(|r| match nodes[..] {
            [only] => r.visit(only, expected),
            _ => {
                r.statements(&nodes);
                0
            }
        });
        let mut found = self.returns.pop().map_or(vec![], |r| r.1);
        found.push(own);
        found
    }

    fn accessors(&mut self, node: Node<'_>, value: usize) {
        for item in children(node) {
            self.block(|r| {
                for name in ["newValue", "oldValue"] {
                    r.b.env.push((name, value));
                }
                if item.kind() == "statements" {
                    r.body(Some(item), value);
                    return;
                }
                if let Some(name) = child(item, "simple_identifier") {
                    r.declare(name, value);
                }
                let expected = if item.kind() == "computed_getter" {
                    value
                } else {
                    0
                };
                r.body(child(item, "statements"), expected);
            });
        }
    }

    /// Variables of a type, a file or a function.
    fn variables(&mut self, node: Node<'_>) {
        self.attributes(node);
        let member = self.b.def.is_none() || self.b.def == self.class;
        let fixed = self.is_static(node);
        let outer = self.fixed;
        self.fixed = fixed || !member && outer;
        let nodes = named(node);
        let mut at = 0;
        while at < nodes.len() {
            let (field, pattern) = nodes[at];
            at += 1;
            if field != "name" || pattern.kind() != "pattern" {
                continue;
            }
            // What belongs to this name.
            let rest: Vec<_> = nodes[at..]
                .iter()
                .take_while(|n| n.0 != "name")
                .copied()
                .collect();
            let find = |kind: &str| rest.iter().find(|n| n.1.kind() == kind).map(|n| n.1);
            let value = rest.iter().find(|n| n.0 == "value").map(|n| n.1);
            let written = find("type_annotation");
            let single =
                child(pattern, "simple_identifier").filter(|_| children(pattern).len() <= 2);
            if !member || single.is_none() {
                let ty = written.map_or(0, |n| self.ty(n));
                let expected = self.b.value(ty);
                let own = value.map_or(0, |n| self.visit(n, expected));
                let row = if ty == 0 { own } else { expected };
                for kind in ["computed_property", "willset_didset_block"] {
                    if let Some(body) = find(kind) {
                        self.accessors(body, row);
                    }
                }
                self.pattern(&every(pattern), row, true);
                continue;
            }
            let name = single.map_or("", |n| self.b.text(n));
            let def = self.define(name, "field", node);
            self.b.defs[def]["s"] = fixed.into();
            if has(node, "protocol_property_requirements") {
                self.b.defs[def]["q"] = true.into();
            }
            // Types belong to the scope around, and values see the members.
            let ty = written.map_or(0, |n| self.ty(n));
            let expected = self.b.value(ty);
            self.inside(def, |r| {
                let own = value.map_or(0, |n| r.visit(n, expected));
                let row = if ty == 0 { own } else { expected };
                r.b.defs[def]["t"] = row.into();
                for kind in ["computed_property", "willset_didset_block"] {
                    if let Some(body) = find(kind) {
                        r.accessors(body, row);
                    }
                }
            });
        }
        self.fixed = outer;
    }

    fn cases(&mut self, node: Node<'_>) {
        let nodes = named(node);
        let value = self.class.map_or(0, |c| self.b.add(json!(["this", c])));
        for (at, (field, item)) in nodes.iter().enumerate() {
            if *field == "raw_value" {
                self.visit(*item, 0);
            }
            if *field != "name" {
                continue;
            }
            let def = self.b.define(self.b.text(*item), "case", node);
            self.b.defs[def]["s"] = true.into();
            self.b.defs[def]["t"] = value.into();
            let Some((_, list)) = nodes.get(at + 1).filter(|n| n.0 == "data_contents") else {
                continue;
            };
            let mut payload: Vec<Value> = Vec::new();
            let mut label = None;
            for part in every(*list) {
                match part.kind() {
                    "simple_identifier" => label = Some(self.b.text(part)),
                    "=" => {
                        if let Some(last) = payload.last_mut() {
                            last[2] = OPTIONAL.into();
                        }
                    }
                    _ if is_type(part) => {
                        let ty = self.ty(part);
                        let own = label.take();
                        payload.push(json!([own.unwrap_or(""), ty, 0, own.unwrap_or("_")]));
                    }
                    _ => {}
                }
            }
            self.b.defs[def]["a"] = payload.into();
        }
    }

    // Statements

    fn statements(&mut self, nodes: &[Node<'_>]) {
        for node in nodes {
            self.visit(*node, 0);
        }
    }

    /// Conditions of `if`, `guard` and `while`. Their names stay declared.
    fn conditions(&mut self, node: Node<'_>) {
        let nodes: Vec<_> = named(node)
            .into_iter()
            .take_while(|(_, n)| !matches!(n.kind(), "statements" | "else" | "{"))
            .collect();
        let mut at = 0;
        while at < nodes.len() {
            let (field, item) = nodes[at];
            at += 1;
            if item.kind() == "case" {
                let end = nodes[at..].iter().position(|n| n.1.kind() == "=");
                let end = at + end.unwrap_or(nodes.len() - at);
                let subject = nodes.get(end + 1).map_or(0, |n| self.visit(n.1, 0));
                let parts: Vec<_> = nodes[at..end].iter().map(|n| n.1).collect();
                self.pattern(&parts, subject, false);
                at = end + 2;
            } else if field == "bound_identifier" {
                let mut ty = 0;
                if let Some((_, own)) = nodes.get(at).filter(|n| n.1.kind() == "type_annotation") {
                    ty = self.ty(*own);
                    at += 1;
                }
                let row = match nodes.get(at).is_some_and(|n| n.1.kind() == "=") {
                    true => {
                        at += 2;
                        let expected = self.b.value(ty);
                        nodes.get(at - 1).map_or(0, |n| self.visit(n.1, expected))
                    }
                    false => self.name(item),
                };
                let row = if ty == 0 {
                    self.wrap("!", row)
                } else {
                    self.b.value(ty)
                };
                self.declare(item, row);
            } else if item.is_named() && item.kind() != "value_binding_pattern" {
                self.visit(item, 0);
            }
        }
    }

    /// Declare the names of a pattern, whose parts are given. `new` is set below `let`.
    fn pattern(&mut self, nodes: &[Node<'_>], subject: usize, mut new: bool) {
        let mut nodes = nodes;
        while let Some((first, rest)) = nodes.split_first() {
            if first.kind() != "value_binding_pattern" && first.kind() != "case" {
                break;
            }
            new |= first.kind() == "value_binding_pattern";
            nodes = rest;
        }
        if let Some(at) = nodes.iter().position(|n| n.kind() == "as") {
            let ty = nodes.get(at + 1).map_or(0, |n| self.ty(*n));
            let value = self.b.value(ty);
            self.pattern(&nodes[..at], value, new);
            return;
        }
        if nodes.first().is_some_and(|n| n.kind() == "is") {
            nodes[1..].iter().for_each(|n| {
                self.ty(*n);
            });
            return;
        }
        let subpatterns: Vec<_> = nodes
            .iter()
            .filter(|n| n.kind() == "pattern")
            .copied()
            .collect();
        let open = nodes.iter().position(|n| n.kind() == "(");
        let before = open.and_then(|at| {
            nodes[..at]
                .iter()
                .rfind(|n| n.kind() == "simple_identifier")
        });
        if let Some(name) = before {
            for own in nodes.iter().filter(|n| n.kind() == "user_type") {
                self.ty(*own);
            }
            let case = self.b.text(*name);
            for (at, part) in subpatterns.iter().enumerate() {
                let row = match subject {
                    0 => 0,
                    _ => self
                        .b
                        .add(json!(["P", subject, case, at, subpatterns.len()])),
                };
                self.pattern(&every(*part), row, new);
            }
            return;
        }
        match (nodes, &subpatterns[..]) {
            (_, [only]) if nodes.iter().all(|n| !n.is_named() || n == only) => {
                let inner = every(*only);
                let row = match nodes.iter().any(|n| n.kind() == "?") {
                    true => self.wrap("!", subject),
                    false => subject,
                };
                self.pattern(&inner, row, new);
            }
            (_, [_, _, ..]) => {
                for (at, part) in subpatterns.iter().enumerate() {
                    let row = self.component(subject, at);
                    self.pattern(&every(*part), row, new);
                }
            }
            ([name, rest @ ..], _) if new && name.kind() == "simple_identifier" => {
                let row = match rest.iter().any(|n| n.kind() == "?") {
                    true => self.wrap("!", subject),
                    false => subject,
                };
                self.declare(*name, row);
            }
            _ => {
                for node in nodes.iter().filter(|n| n.is_named()) {
                    match is_type(*node) {
                        true => {
                            self.ty(*node);
                        }
                        false if nodes[0].kind() == "." => {}
                        false => {
                            self.visit(*node, subject);
                        }
                    }
                }
            }
        }
    }

    // Expressions

    fn name(&mut self, node: Node<'_>) -> usize {
        let text = self.b.text(node);
        match text {
            "self" => return self.this(),
            "Self" => {
                let own = self.class.map(|c| self.b.add(json!(["this", c])));
                let row = own.map_or(0, |own| self.b.add(json!(["#", own])));
                self.b.site(node, "name", text)(&mut self.b, row);
                return row;
            }
            _ => {}
        }
        let local = self.b.local(text);
        let row = local.unwrap_or_else(|| self.b.add(json!(["N", self.b.def, text, null])));
        // Of the local names only functions have nodes.
        if local.is_none() || self.b.rows[row][0] == "D" {
            self.b.site(node, "name", text)(&mut self.b, row);
        }
        row
    }

    /// An expression whose value may be the start of a longer chain.
    fn link(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "call_expression" => self.call(node, expected),
            "navigation_expression" => {
                let mut row = 0;
                let Some(target) = node.child_by_field_name("target") else {
                    return 0;
                };
                if target.kind() != "key_path_expression" {
                    row = self.last(target, expected);
                } else {
                    for own in children(target) {
                        if own.kind() == "type_identifier" {
                            let ty = self.b.add(json!(["T", self.b.def, self.b.text(own), []]));
                            self.b.site(own, "name", self.b.text(own))(&mut self.b, ty);
                        }
                    }
                }
                if has(node, "?") {
                    row = self.wrap("!", row);
                }
                let suffix = child(node, "navigation_suffix");
                let Some(name) = suffix.and_then(|n| children(n).first().copied()) else {
                    return 0;
                };
                let text = self.b.text(name);
                if text == "self" {
                    let ty = self.wrap("#", row);
                    return if ty == 0 {
                        0
                    } else {
                        self.instance("Metatype", &[ty])
                    };
                }
                let row = self.member_of(row, text);
                self.b.site(name, "name", text)(&mut self.b, row);
                row
            }
            "postfix_expression" => {
                let target = node.child_by_field_name("target");
                let row = target.map_or(0, |n| self.link(n, expected));
                self.wrap("!", row)
            }
            "prefix_expression" if every(node).first().is_some_and(|n| n.kind() == ".") => {
                // `.member` of the expected type
                let Some(name) = node.child_by_field_name("target") else {
                    return 0;
                };
                if name.kind() != "simple_identifier" {
                    return 0;
                }
                let owner = self.wrap("#", expected);
                self.member_of(owner, self.b.text(name))
            }
            _ => self.visit(node, if is_link(node) { expected } else { 0 }),
        }
    }

    /// The operand next to a `.`: the grammar reads `!a.b` as `(!a).b`, and `a + b.c` alike.
    fn last(&mut self, node: Node<'_>, expected: usize) -> usize {
        let (first, last) = match node.kind() {
            "prefix_expression" if !has(node, ".") => (None, node.child_by_field_name("target")),
            "additive_expression"
            | "multiplicative_expression"
            | "comparison_expression"
            | "equality_expression"
            | "conjunction_expression"
            | "disjunction_expression" => (
                node.child_by_field_name("lhs"),
                node.child_by_field_name("rhs"),
            ),
            _ => (None, None),
        };
        first.map(|n| self.visit(n, 0));
        match last {
            Some(last) => self.last(last, 0),
            None => self.link(node, expected),
        }
    }

    fn call(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let (Some(&(mut function)), Some(suffix)) = (parts.first(), parts.get(1)) else {
            return 0;
        };
        // `call(a) { }` can be read as `(call(a)) { }`.
        let mut suffixes = vec![*suffix];
        let mut inner = None;
        if function.kind() == "call_expression" && child(*suffix, "value_arguments").is_none() {
            let own = children(function);
            let list = own
                .get(1)
                .filter(|n| child(**n, "lambda_literal").is_none());
            if let Some(list) =
                list.filter(|n| child(**n, "value_arguments").is_some_and(|n| has(n, "(")))
            {
                suffixes.insert(0, *list);
                inner = Some(function);
                function = own[0];
            }
        }
        let last = match function.kind() {
            "navigation_expression" => {
                child(function, "navigation_suffix").and_then(|n| children(n).first().copied())
            }
            "prefix_expression" => function.child_by_field_name("target"),
            "simple_identifier" => Some(function),
            _ => None,
        };
        let name = last.map_or("", |n| self.b.text(n));
        let site = self.b.site(node, "call", name);
        let second = inner.map(|n| self.b.site(n, "call", name));
        // `handler?(value)`
        let bare = (function.kind() == "postfix_expression")
            .then_some(())
            .and_then(|()| function.child_by_field_name("target"));
        let list = child(suffixes[0], "value_arguments");
        if let Some(labels) = list.and_then(|l| self.labels(l)) {
            let row = self.link(function, 0);
            let row = self.b.add(json!(["LB", row, labels]));
            site(&mut self.b, row);
            return row;
        }
        if function.kind() == "simple_identifier" && name == "type" {
            let own = list.and_then(|l| children(l).first().copied());
            if let Some(value) = own.filter(|n| child(*n, "value_argument_label").is_some()) {
                let row = value
                    .child_by_field_name("value")
                    .map_or(0, |n| self.visit(n, 0));
                let ty = self.wrap("#", row);
                return self.instance("Metatype", &[ty]);
            }
        }
        let plain = list.is_none_or(|l| has(l, "("));
        let callee = match function.kind() {
            "array_literal" | "dictionary_literal" if plain => self.written(function),
            "prefix_expression" if has(function, ".") => self.link(function, expected),
            "prefix_expression" => last.map_or(0, |n| self.visit(n, 0)),
            _ => self.link(bare.unwrap_or(function), expected),
        };
        let row = self.b.reserve();
        let (mut rows, mut labels) = (vec![], vec![]);
        for suffix in suffixes {
            self.arguments(suffix, row, &mut rows, &mut labels);
        }
        if let Some(second) = second {
            second(&mut self.b, row);
        }
        if plain {
            self.b.rows[row] = json!(["C", callee, rows, labels, [], expected, self.awaits]);
            site(&mut self.b, row);
        } else {
            // `values[0]` is read as a call of `values`.
            let member = self.member_of(callee, "[]");
            self.b.rows[row] = json!(["C", member, rows, labels, []]);
            site(&mut self.b, callee);
        }
        row
    }

    /// The type in `[Int]()`, which reads like a value.
    fn written(&mut self, node: Node<'_>) -> usize {
        let mut args = Vec::new();
        for item in children(node) {
            args.push(match item.kind() {
                "simple_identifier" | "navigation_expression" => {
                    self.b.add(json!(["T", self.b.def, self.b.text(item), []]))
                }
                "array_literal" | "dictionary_literal" => self.written(item),
                _ => 0,
            });
        }
        let name = if node.kind() == "array_literal" {
            "Array"
        } else {
            "Dictionary"
        };
        self.standard(name, &args)
    }

    /// The labels in `insert(_:at:)`.
    fn labels(&self, list: Node<'_>) -> Option<Vec<&'s str>> {
        let item = child(list, "value_argument").filter(|_| children(list).len() == 1)?;
        let labels = fields(item, "reference_specifier");
        let labels: Vec<_> = labels
            .iter()
            .filter_map(|n| children(*n).first().copied())
            .collect();
        (!labels.is_empty()).then(|| labels.into_iter().map(|n| self.b.text(n)).collect())
    }

    /// Arguments of a call as rows and labels. Row `call` is reserved for it.
    fn arguments(
        &mut self,
        suffix: Node<'_>,
        call: usize,
        rows: &mut Vec<usize>,
        labels: &mut Vec<Option<&'s str>>,
    ) {
        let mut label = Some("{");
        for part in children(suffix) {
            match part.kind() {
                "value_arguments" => {
                    for item in children(part) {
                        if item.kind() != "value_argument" {
                            continue;
                        }
                        let own = child(item, "value_argument_label")
                            .and_then(|n| children(n).first().copied());
                        labels.push(own.map(|n| self.b.text(n)));
                        let expected = self.b.add(json!(["X", call, rows.len()]));
                        let value = item.child_by_field_name("value");
                        rows.push(value.map_or(0, |n| self.visit(n, expected)));
                    }
                }
                "simple_identifier" => label = Some(self.b.text(part)),
                "lambda_literal" => {
                    labels.push(label);
                    let expected = self.b.add(json!(["X", call, rows.len()]));
                    rows.push(self.visit(part, expected));
                }
                _ => {}
            }
        }
    }

    /// The highest `$0` in a closure, without those of inner closures.
    fn positions(&self, node: Node<'_>) -> usize {
        let own = |n: Node<'_>| match n.kind() {
            "lambda_literal" => 0,
            "simple_identifier" => {
                let number = self
                    .b
                    .text(n)
                    .strip_prefix('$')
                    .and_then(|t| t.parse::<usize>().ok());
                number.map_or(0, |n| n + 1)
            }
            _ => self.positions(n),
        };
        children(node).into_iter().map(own).max().unwrap_or(0)
    }

    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        let fixed = self.fixed;
        let awaits = std::mem::take(&mut self.awaits);
        self.block(|r| {
            for item in child(node, "capture_list").map_or(vec![], children) {
                let value = item.child_by_field_name("value").map(|n| r.visit(n, 0));
                if let (Some(value), Some(name)) = (value, item.child_by_field_name("name")) {
                    r.declare(name, value);
                }
            }
            let form = child(node, "lambda_function_type");
            let list = form.and_then(|n| child(n, "lambda_function_type_parameters"));
            let list = list.map_or(vec![], children);
            let mut rows = Vec::new();
            let count = if list.is_empty() {
                r.positions(node)
            } else {
                list.len()
            };
            let given = |r: &mut Self, at: usize| match expected {
                0 => 0,
                _ => r.b.add(json!(["LP", expected, at, count])),
            };
            if list.is_empty() {
                const NAMES: [&str; 6] = ["$0", "$1", "$2", "$3", "$4", "$5"];
                for (at, name) in NAMES.into_iter().enumerate().take(count) {
                    let row = given(r, at);
                    r.b.env.push((name, row));
                    rows.push(row);
                }
            }
            for (at, item) in list.iter().enumerate() {
                let own = children(*item);
                let ty = own.iter().find(|n| is_type(**n)).map_or(0, |n| r.ty(*n));
                let row = if ty == 0 { given(r, at) } else { r.b.value(ty) };
                if let Some(name) = own.iter().rfind(|n| n.kind() == "simple_identifier") {
                    r.declare(*name, row);
                }
                rows.push(row);
            }
            let written = form.map_or(vec![], every);
            let arrow = written.iter().position(|n| n.kind() == "->");
            let ty = arrow
                .and_then(|at| written.get(at + 1))
                .map_or(0, |n| r.ty(*n));
            let result = match (ty, expected) {
                (0, 0) => 0,
                (0, _) => r.b.add(json!(["R", expected])),
                _ => r.b.value(ty),
            };
            let found = r.body(child(node, "statements"), result);
            let own = if ty == 0 {
                r.known(found)
            } else {
                r.b.value(ty)
            };
            r.fixed = fixed;
            r.awaits = awaits;
            r.b.add(json!(["L", rows, own, "value or void", waits(node)]))
        })
    }

    fn visit(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "import_declaration" => {
                let path = child(node, "identifier").map_or(vec![], children);
                let exported = self
                    .b
                    .text(node)
                    .trim_start_matches('@')
                    .starts_with("_exported");
                if let Some(name) = path.first() {
                    self.uses.push(json!([self.b.text(*name), exported]));
                }
                0
            }
            "class_declaration" | "protocol_declaration" => {
                self.class(node);
                0
            }
            "function_declaration"
            | "init_declaration"
            | "subscript_declaration"
            | "protocol_function_declaration" => {
                self.function(node);
                0
            }
            "deinit_declaration" => {
                let body = child(node, "function_body").and_then(|n| child(n, "statements"));
                self.body(body, 0);
                0
            }
            "property_declaration" | "protocol_property_declaration" => {
                self.variables(node);
                0
            }
            "enum_entry" => {
                self.cases(node);
                0
            }
            "typealias_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.b.text(n));
                let def = self.define(name, "alias", node);
                self.inside(def, |r| {
                    r.generics(def, node);
                    let own = children(node).into_iter().rfind(|n| is_type(*n));
                    let row = own.map_or(0, |n| r.ty(n));
                    r.b.defs[def]["t"] = row.into();
                });
                0
            }
            "associatedtype_declaration" | "directive" | "availability_condition" => 0,
            "simple_identifier" => self.name(node),
            "self_expression" => self.this(),
            "super_expression" => self.class.map_or(0, |c| self.b.add(json!(["base", c]))),
            "integer_literal" | "hex_literal" | "oct_literal" | "bin_literal" => {
                self.literal("Int", &[])
            }
            "real_literal" => self.literal("Double", &[]),
            "boolean_literal" => self.literal("Bool", &[]),
            "nil" => self.b.add(json!(["null"])),
            "line_string_literal" | "multi_line_string_literal" | "raw_string_literal" => {
                self.statements(&children(node));
                self.literal("String", &[])
            }
            "array_literal" => {
                let item = self.wrap("E", expected);
                let rows: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| self.visit(n, item))
                    .collect();
                let own = self.known(rows);
                let own = self.wrap("#", own);
                self.literal("Array", &[own])
            }
            "dictionary_literal" => {
                let value = match expected {
                    0 => 0,
                    _ => {
                        let member = self.member_of(expected, "[]");
                        let own = self.b.add(json!(["C", member, [0], [null], []]));
                        self.wrap("!", own)
                    }
                };
                let keys: Vec<_> = fields(node, "key")
                    .into_iter()
                    .map(|n| self.visit(n, 0))
                    .collect();
                let values = fields(node, "value")
                    .into_iter()
                    .map(|n| self.visit(n, value))
                    .collect();
                let args = [self.known(keys), self.known(values)];
                self.literal("Dictionary", &args)
            }
            "tuple_expression" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                let mut label = "";
                let count = fields(node, "value").len();
                for (field, item) in named(node) {
                    if field == "name" {
                        label = self.b.text(item);
                    } else if field == "value" {
                        let own = if count == 1 {
                            expected
                        } else {
                            self.component(expected, rows.len())
                        };
                        rows.push(self.visit(item, own));
                        names.push(std::mem::take(&mut label));
                    }
                }
                if let [only] = rows[..] {
                    return only;
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "call_expression" | "navigation_expression" | "postfix_expression" => {
                let row = self.link(node, expected);
                if optional(node) {
                    self.maybe(row)
                } else {
                    row
                }
            }
            "prefix_expression" => {
                if has(node, ".") {
                    return self.link(node, expected);
                }
                let row = node
                    .child_by_field_name("target")
                    .map_or(0, |n| self.visit(n, expected));
                match self.b.text(node).starts_with('!') {
                    true => self.instance("Bool", &[]),
                    false => row,
                }
            }
            "constructor_expression" => {
                let ty = node
                    .child_by_field_name("constructed_type")
                    .map_or(0, |n| self.ty(n));
                let row = self.b.reserve();
                let suffix = child(node, "constructor_suffix");
                let (mut rows, mut labels) = (vec![], vec![]);
                if let Some(suffix) = suffix {
                    self.arguments(suffix, row, &mut rows, &mut labels);
                }
                self.b.rows[row] = json!(["C", ty, rows, labels, []]);
                row
            }
            "lambda_literal" => self.lambda(node, expected),
            // `#require(value)` unwraps.
            "macro_invocation"
                if children(node)
                    .first()
                    .is_some_and(|n| self.b.text(*n) == "require") =>
            {
                let mut rows = vec![];
                if let Some(suffix) = child(node, "call_suffix") {
                    self.arguments(suffix, 0, &mut rows, &mut vec![]);
                }
                rows.first().map_or(0, |row| self.wrap("!", *row))
            }
            "try_expression" | "await_expression" => {
                let own = node
                    .child_by_field_name("expr")
                    .or_else(|| children(node).pop());
                let outer = self.awaits;
                self.awaits |= node.kind() == "await_expression";
                let row = own.map_or(0, |n| self.visit(n, expected));
                self.awaits = outer;
                match self.b.text(node).starts_with("try?") {
                    true => self.maybe(row),
                    false => row,
                }
            }
            "as_expression" => {
                let ty = children(node)
                    .into_iter()
                    .rfind(|n| is_type(*n))
                    .map_or(0, |n| self.ty(n));
                let value = self.b.value(ty);
                node.child_by_field_name("expr")
                    .map(|n| self.visit(n, value));
                match child(node, "as_operator").is_some_and(|n| self.b.text(n) == "as?") {
                    true => self.maybe(value),
                    false => value,
                }
            }
            "check_expression" => {
                node.child_by_field_name("target").map(|n| self.visit(n, 0));
                children(node)
                    .into_iter()
                    .filter(|n| is_type(*n))
                    .for_each(|n| {
                        self.ty(n);
                    });
                self.instance("Bool", &[])
            }
            "ternary_expression" => {
                node.child_by_field_name("condition")
                    .map(|n| self.visit(n, 0));
                let first = node
                    .child_by_field_name("if_true")
                    .map_or(0, |n| self.visit(n, expected));
                let second = node
                    .child_by_field_name("if_false")
                    .map_or(0, |n| self.visit(n, expected));
                self.known(vec![first, second])
            }
            "nil_coalescing_expression" => {
                let first = node
                    .child_by_field_name("value")
                    .map_or(0, |n| self.visit(n, 0));
                let first = self.wrap("!", first);
                let wanted = if first == 0 { expected } else { first };
                let second = node
                    .child_by_field_name("if_nil")
                    .map_or(0, |n| self.visit(n, wanted));
                self.known(vec![first, second])
            }
            "additive_expression"
            | "multiplicative_expression"
            | "infix_expression"
            | "bitwise_operation" => {
                let left = node
                    .child_by_field_name("lhs")
                    .map_or(0, |n| self.visit(n, 0));
                let right = node
                    .child_by_field_name("rhs")
                    .map_or(0, |n| self.visit(n, 0));
                let operator = node
                    .child_by_field_name("op")
                    .map_or("", |n| self.b.text(n));
                self.b.add(json!(["B", operator, left, right]))
            }
            "comparison_expression" if self.generic_member(node).is_some() => {
                // `Foo<Int>.make()` is read as two comparisons.
                self.generic_member(node).map_or(0, |(name, given, rest)| {
                    let given = self.b.add(json!(["T", self.b.def, self.b.text(given), []]));
                    let ty = self
                        .b
                        .add(json!(["T", self.b.def, self.b.text(name), [given]]));
                    let value = self.b.value(ty);
                    self.visit(rest, value)
                })
            }
            "equality_expression"
            | "comparison_expression"
            | "conjunction_expression"
            | "disjunction_expression" => {
                let (left, right) = (
                    node.child_by_field_name("lhs"),
                    node.child_by_field_name("rhs"),
                );
                // `.member` takes its type from the other side.
                let implicit = |n: Option<Node<'_>>| {
                    n.is_some_and(|n| n.kind() == "prefix_expression" && has(n, "."))
                };
                let (first, second) = if implicit(left) {
                    (right, left)
                } else {
                    (left, right)
                };
                let row = first.map_or(0, |n| self.visit(n, 0));
                second.map(|n| self.visit(n, row));
                self.instance("Bool", &[])
            }
            "range_expression" => {
                let start = node
                    .child_by_field_name("start")
                    .map_or(0, |n| self.visit(n, 0));
                node.child_by_field_name("end").map(|n| self.visit(n, 0));
                let own = self.wrap("#", start);
                self.instance("Range", &[own])
            }
            "open_end_range_expression" | "open_start_range_expression" => {
                let own = children(node).pop().map_or(0, |n| self.visit(n, 0));
                let own = self.wrap("#", own);
                self.instance("PartialRange", &[own])
            }
            "fully_open_range" => self.instance("UnboundedRange", &[]),
            "assignment" => {
                let left = node
                    .child_by_field_name("target")
                    .map_or(0, |n| self.visit(n, 0));
                node.child_by_field_name("result")
                    .map(|n| self.visit(n, left));
                0
            }
            "directly_assignable_expression" | "interpolated_expression" => {
                let rows: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| self.visit(n, 0))
                    .collect();
                rows.first().copied().unwrap_or(0)
            }
            "control_transfer_statement" => {
                let returns = has(node, "return");
                let expected = self.returns.last().filter(|_| returns).map_or(0, |r| r.0);
                for part in children(node) {
                    let row = self.visit(part, expected);
                    if let Some(outer) = self.returns.last_mut().filter(|_| returns) {
                        outer.1.push(row);
                    }
                }
                0
            }
            "if_statement" => {
                let nodes = every(node);
                let end = nodes
                    .iter()
                    .position(|n| n.kind() == "else")
                    .unwrap_or(nodes.len());
                let first = self.block(|r| {
                    r.conditions(node);
                    let own = nodes[..end].iter().find(|n| n.kind() == "statements");
                    own.map_or(0, |n| r.value(*n, expected))
                });
                let mut rows = vec![first];
                for part in nodes[end..].iter().filter(|n| n.is_named()) {
                    rows.push(match part.kind() {
                        "statements" => self.block(|r| r.value(*part, expected)),
                        _ => self.visit(*part, expected),
                    });
                }
                self.known(rows)
            }
            "guard_statement" => {
                let depth = self.b.env.len();
                self.conditions(node);
                let new = self.b.env.split_off(depth);
                if let Some(body) = child(node, "statements") {
                    self.block(|r| r.statements(&children(body)));
                }
                self.b.env.extend(new);
                0
            }
            "while_statement" | "repeat_while_statement" => self.block(|r| {
                r.conditions(node);
                for body in children(node) {
                    if body.kind() == "statements" {
                        r.statements(&children(body));
                    }
                }
                if node.kind() == "repeat_while_statement" {
                    fields(node, "condition").into_iter().for_each(|n| {
                        r.visit(n, 0);
                    });
                }
                0
            }),
            "for_statement" => self.block(|r| {
                let list = node
                    .child_by_field_name("collection")
                    .map_or(0, |n| r.visit(n, 0));
                let ty = r.typed(node);
                let item = if ty == 0 {
                    r.wrap("E", list)
                } else {
                    r.b.value(ty)
                };
                if let Some(pattern) = node.child_by_field_name("item") {
                    let parts = every(pattern);
                    let case = parts.first().is_some_and(|n| n.kind() == "case");
                    r.pattern(&parts, item, !case);
                }
                for part in children(node) {
                    match part.kind() {
                        "where_clause" | "statements" => r.statements(&children(part)),
                        _ => {}
                    }
                }
                0
            }),
            "switch_statement" => {
                let subject = node
                    .child_by_field_name("expr")
                    .map_or(0, |n| self.visit(n, 0));
                let mut rows = Vec::new();
                for entry in children(node) {
                    if entry.kind() == "switch_entry" {
                        rows.push(self.block(|r| {
                            let mut row = 0;
                            for part in children(entry) {
                                match part.kind() {
                                    "switch_pattern" => {
                                        let own = child(part, "pattern").map_or(vec![], every);
                                        r.pattern(&own, subject, false);
                                    }
                                    "statements" => row = r.value(part, expected),
                                    _ => {
                                        r.visit(part, 0);
                                    }
                                }
                            }
                            row
                        }));
                    }
                }
                self.known(rows)
            }
            "do_statement" => {
                for part in children(node) {
                    self.block(|r| {
                        if part.kind() == "catch_block" {
                            let error = r.instance("Error", &[]);
                            r.b.env.push(("error", error));
                            let own = part.child_by_field_name("error").map_or(vec![], every);
                            r.pattern(&own, 0, false);
                            for item in children(part) {
                                match item.kind() {
                                    "statements" | "where_clause" => r.statements(&children(item)),
                                    _ => {}
                                }
                            }
                        } else {
                            r.statements(&children(part));
                        }
                    });
                }
                0
            }
            "statements" => {
                self.block(|r| r.statements(&children(node)));
                0
            }
            _ if is_type(node) => {
                self.ty(node);
                0
            }
            _ => {
                self.statements(&children(node));
                0
            }
        }
    }

    /// Statements whose only expression is their value.
    fn value(&mut self, node: Node<'_>, expected: usize) -> usize {
        match children(node)[..] {
            [only] => self.visit(only, expected),
            ref all => {
                self.statements(all);
                0
            }
        }
    }

    /// Name, type argument and the rest of `Foo<Int>.make()`.
    fn generic_member<'t>(&self, node: Node<'t>) -> Option<(Node<'t>, Node<'t>, Node<'t>)> {
        let part = |node: Node<'t>, sign: &str| {
            let op = node.child_by_field_name("op")?;
            let fits = node.kind() == "comparison_expression" && self.b.text(op) == sign;
            fits.then_some((
                node.child_by_field_name("lhs")?,
                node.child_by_field_name("rhs")?,
            ))
        };
        let (name, rest) = part(node, "<")?;
        let (given, rest) = part(rest, ">")?;
        let plain = |n: Node<'_>| n.kind() == "simple_identifier";
        let mut first = rest;
        while let Some(next) = first.named_child(0).filter(|_| is_link(first)) {
            if first.kind() == "prefix_expression" {
                break;
            }
            first = next;
        }
        let implicit = first.kind() == "prefix_expression" && has(first, ".");
        (plain(name) && plain(given) && implicit).then_some((name, given, rest))
    }
}
