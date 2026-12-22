// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations and typed expressions of a C# file, see `nominal::build`.

use super::super::runtime;
use super::nominal::build::{
    child, children, fields, has, parse, Builder, OPTIONAL, RECEIVER, VARIADIC,
};
use crate::value::{json, Value};
use tree_sitter::Node;

pub(super) fn annotate(file: &mut Value, src: &str) {
    let Some(tree) = parse("csharp", src) else {
        return;
    };
    let mut reader = Reader {
        b: Builder::new(src),
        class: None,
        returns: Vec::new(),
        uses: Vec::new(),
    };
    reader.members(tree.root_node());
    let uses = std::mem::take(&mut reader.uses);
    reader.b.finish(file);
    file["nominal"]["uses"] = uses.into();
    runtime::record(file, runtime::find(tree.root_node(), src, "csharp"));
}

struct Reader<'s> {
    b: Builder<'s>,
    /// Innermost type declaration.
    class: Option<usize>,
    /// Expected type and results of the functions around the current node.
    returns: Vec<(usize, Vec<usize>)>,
    /// `using` directives as [namespace declaration, alias, path row, static, global, path].
    uses: Vec<Value>,
}

/// Framework name of a keyword type.
fn predefined(name: &str) -> &str {
    match name {
        "int" => "Int32",
        "uint" => "UInt32",
        "long" => "Int64",
        "ulong" => "UInt64",
        "short" => "Int16",
        "ushort" => "UInt16",
        "byte" => "Byte",
        "sbyte" => "SByte",
        "string" => "String",
        "object" => "Object",
        "bool" => "Boolean",
        "char" => "Char",
        "double" => "Double",
        "float" => "Single",
        "decimal" => "Decimal",
        "void" => "Void",
        other => other,
    }
}

/// Whether a block ends by throwing.
fn throws(block: Node<'_>) -> bool {
    let last = children(block).pop();
    last.is_some_and(|n| n.kind() == "throw_statement")
}

impl<'s> Reader<'s> {
    fn standard(&mut self, name: &str, args: &[usize]) -> usize {
        self.b.add(json!(["S", name, args]))
    }

    fn instance(&mut self, name: &str) -> usize {
        let ty = self.standard(name, &[]);
        self.b.value(ty)
    }

    fn modifier(&self, node: Node<'_>, name: &str) -> bool {
        let own = children(node).into_iter();
        own.filter(|n| n.kind() == "modifier")
            .any(|n| self.b.text(n) == name)
    }

    // Types

    /// Dotted path and type arguments of a type name.
    fn path(&mut self, node: Node<'_>, path: &mut Vec<&'s str>) -> Vec<usize> {
        match node.kind() {
            "qualified_name" | "alias_qualified_name" => {
                if let Some(left) = node.child_by_field_name("qualifier") {
                    self.path(left, path);
                }
                node.child_by_field_name("name")
                    .map_or(vec![], |name| self.path(name, path))
            }
            "generic_name" => {
                path.extend(child(node, "identifier").map(|n| self.b.text(n)));
                child(node, "type_argument_list").map_or(vec![], |list| {
                    let args: Vec<_> = children(list).into_iter().map(|a| self.ty(a)).collect();
                    match args.is_empty() {
                        // `typeof(Map<,>)`
                        true => vec![0; self.b.text(list).matches(',').count() + 1],
                        false => args,
                    }
                })
            }
            _ => {
                path.push(self.b.text(node));
                vec![]
            }
        }
    }

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "predefined_type" => {
                let name = predefined(self.b.text(node));
                self.standard(name, &[])
            }
            "implicit_type" => 0,
            "identifier" | "qualified_name" | "generic_name" | "alias_qualified_name" => {
                let mut path = Vec::new();
                let args = self.path(node, &mut path);
                let name = path.last().copied().unwrap_or_default();
                if matches!(name, "dynamic" | "var") {
                    return 0;
                }
                let row = self.b.add(json!(["T", self.b.def, path.join("."), args]));
                self.b.site(node, "name", name)(&mut self.b, row);
                row
            }
            "array_type" => {
                let item = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                if let Some(rank) = node.child_by_field_name("rank") {
                    self.all(rank);
                }
                self.standard("Array", &[item])
            }
            "tuple_type" => {
                let (mut types, mut names) = (Vec::new(), Vec::new());
                for item in children(node) {
                    types.push(item.child_by_field_name("type").map_or(0, |n| self.ty(n)));
                    let name = item.child_by_field_name("name");
                    names.push(name.map_or("", |n| self.b.text(n)));
                }
                self.b.add(json!(["(", types, names]))
            }
            "nullable_type" => {
                let inner = children(node).pop().map_or(0, |n| self.ty(n));
                self.wrap("?", inner)
            }
            "ref_type" | "scoped_type" | "pointer_type" => {
                let inner = node
                    .child_by_field_name("type")
                    .or_else(|| children(node).pop());
                inner.map_or(0, |n| self.ty(n))
            }
            _ => 0,
        }
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!([operation, row])),
        }
    }

    // Declarations

    fn members(&mut self, node: Node<'_>) {
        let outer = self.b.def;
        for member in children(node) {
            self.member(member);
        }
        self.b.def = outer;
    }

    /// Attributes of a declaration, a parameter or a type parameter.
    fn attributes(&mut self, node: Node<'_>) {
        for list in children(node) {
            if list.kind() == "attribute_list" {
                self.all(list);
            }
        }
    }

    /// `[Name(value, Property = value)]`. The class can have `Attribute` after its name.
    fn attribute(&mut self, node: Node<'_>) {
        if let Some(name) = node.child_by_field_name("name") {
            let mut path = Vec::new();
            let args = self.path(name, &mut path);
            let row = json!(["AT", self.b.def, path.join("."), args]);
            let row = self.b.add(row);
            let last = path.last().copied().unwrap_or_default();
            self.b.site(name, "name", last)(&mut self.b, row);
        }
        let list = child(node, "attribute_argument_list");
        for item in list.map(children).into_iter().flatten() {
            // Without the name of a property or parameter in front.
            if let Some(value) = children(item).pop() {
                self.visit(value, 0);
            }
        }
    }

    fn member(&mut self, node: Node<'_>) {
        self.attributes(node);
        let name = node.child_by_field_name("name");
        let text = name.map_or("", |n| self.b.text(n));
        match node.kind() {
            "using_directive" => self.using(node),
            "file_scoped_namespace_declaration" => {
                // It holds the rest of the file.
                self.b.def = Some(self.b.define(text, "ns", node));
                self.members(node);
                self.b.def = self.b.defs.iter().position(|d| d["k"] == "ns");
            }
            "namespace_declaration" => {
                let def = self.b.define(text, "ns", node);
                self.b.def = Some(def);
                if let Some(body) = node.child_by_field_name("body") {
                    self.members(body);
                }
                self.b.def = self.b.defs[def]["p"].as_u64().map(|p| p as usize);
            }
            "record_declaration" if has(node, "struct") => self.class(node, text, "struct"),
            "class_declaration" | "record_declaration" => self.class(node, text, "class"),
            "struct_declaration" | "record_struct_declaration" => self.class(node, text, "struct"),
            "interface_declaration" => self.class(node, text, "interface"),
            "enum_declaration" => {
                let def = self.b.define(text, "enum", node);
                let value = self.b.add(json!(["this", def]));
                let body = node.child_by_field_name("body");
                for item in body.map(children).into_iter().flatten() {
                    self.attributes(item);
                }
                self.b.within(def, |b| {
                    for item in body.map(children).into_iter().flatten() {
                        if let Some(name) = item.child_by_field_name("name") {
                            let member = b.define(b.text(name), "field", item);
                            b.defs[member]["t"] = value.into();
                            b.defs[member]["s"] = true.into();
                        }
                    }
                });
            }
            "delegate_declaration" => {
                let def = self.b.define(text, "delegate", node);
                self.inside(def, |r| {
                    r.signature(def, node);
                });
            }
            "field_declaration" | "event_field_declaration" => {
                for list in children(node) {
                    if list.kind() == "variable_declaration" {
                        let fixed = self.modifier(node, "static") || self.modifier(node, "const");
                        self.fields(list, fixed);
                    }
                }
            }
            "property_declaration" | "event_declaration" => {
                let explicit = child(node, "explicit_interface_specifier").is_some();
                let def = self
                    .b
                    .define(if explicit { "" } else { text }, "field", node);
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let value = self.b.value(ty);
                self.b.defs[def]["t"] = value.into();
                self.b.defs[def]["s"] = self.modifier(node, "static").into();
                self.b.defs[def]["o"] = self.modifier(node, "override").into();
                self.accessors(def, node, value);
            }
            "indexer_declaration" => {
                let def = self.b.define("[]", "method", node);
                self.inside(def, |r| {
                    r.signature(def, node);
                    let result = r.b.defs[def]["r"].as_u64().unwrap_or_default();
                    let value = r.b.value(result as usize);
                    r.accessors(def, node, value);
                });
            }
            "method_declaration" => {
                let explicit = child(node, "explicit_interface_specifier").is_some();
                let def = self
                    .b
                    .define(if explicit { "" } else { text }, "method", node);
                self.function(def, node);
            }
            "constructor_declaration" => {
                let kind = if self.modifier(node, "static") {
                    "init"
                } else {
                    "ctor"
                };
                let def = self.b.define(text, kind, node);
                self.function(def, node);
            }
            "operator_declaration" | "conversion_operator_declaration" => {
                let operator = node.child_by_field_name("operator");
                let name = match operator {
                    Some(operator) => format!("op{}", self.b.text(operator)),
                    None => "implicit".into(),
                };
                let def = self.b.define(&name, "method", node);
                self.function(def, node);
            }
            "destructor_declaration" => {
                let def = self.b.define("", "method", node);
                self.function(def, node);
            }
            "global_statement" => {
                self.all(node);
            }
            "attribute_list" | "global_attribute" => {
                self.all(node);
            }
            kind if kind.starts_with("preproc")
                || kind == "declaration_list"
                || kind == "ERROR" =>
            {
                self.members_in_place(node);
            }
            _ => {}
        }
    }

    /// Members under a conditional directive belong to the same owner.
    fn members_in_place(&mut self, node: Node<'_>) {
        for member in children(node) {
            self.member(member);
        }
    }

    fn using(&mut self, node: Node<'_>) {
        let alias = node.child_by_field_name("name");
        let Some(target) = children(node).into_iter().rev().find(|n| Some(*n) != alias) else {
            return;
        };
        let text = self.b.text(target);
        let row = self.ty(target);
        self.b.site(node, "import", "")(&mut self.b, row);
        self.uses.push(json!([
            self.b.def,
            alias.map(|n| self.b.text(n)),
            row,
            has(node, "static"),
            has(node, "global"),
            text
        ]));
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

    fn class(&mut self, node: Node<'_>, name: &'s str, kind: &str) {
        let def = self.b.define(name, kind, node);
        self.b.defs[def]["m"] = self.modifier(node, "partial").into();
        // Local names of an outer type are not visible.
        let env = std::mem::take(&mut self.b.env);
        let class = self.class.replace(def);
        self.inside(def, |r| {
            r.generics(def, node);
            let primary = child(node, "parameter_list");
            if let Some(list) = primary {
                r.b.defs[def]["a"] = r.parameters(list).into();
                let made = r.b.define(name, "ctor", list);
                r.b.defs[made]["a"] = r.b.defs[def]["a"].clone();
                if node.kind().starts_with("record") {
                    for parameter in children(list) {
                        let ty = parameter.child_by_field_name("type");
                        let ty = ty.map_or(0, |n| r.ty(n));
                        if let Some(name) = parameter.child_by_field_name("name") {
                            let field = r.b.define(r.b.text(name), "field", parameter);
                            r.b.defs[field]["t"] = r.b.value(ty).into();
                        }
                    }
                }
            }
            if let Some(list) = child(node, "base_list") {
                let mut bases = Vec::new();
                for base in children(list) {
                    match base.kind() {
                        "argument_list" => {
                            r.arguments(base, 0);
                        }
                        "primary_constructor_base_type" => {
                            for part in children(base) {
                                match part.kind() {
                                    "argument_list" => {
                                        r.arguments(part, 0);
                                    }
                                    _ => bases.push(r.ty(part)),
                                }
                            }
                        }
                        _ => bases.push(r.ty(base)),
                    }
                }
                bases.retain(|b| *b != 0);
                r.b.defs[def]["b"] = bases.into();
            }
            if let Some(body) = node.child_by_field_name("body") {
                r.members(body);
            }
        });
        self.class = class;
        self.b.env = env;
    }

    fn fields(&mut self, list: Node<'_>, fixed: bool) {
        let ty = list.child_by_field_name("type").map_or(0, |n| self.ty(n));
        let value = self.b.value(ty);
        for item in children(list) {
            if item.kind() != "variable_declarator" {
                continue;
            }
            let Some(name) = item.child_by_field_name("name") else {
                continue;
            };
            let def = self.b.define(self.b.text(name), "field", item);
            self.b.defs[def]["t"] = value.into();
            self.b.defs[def]["s"] = fixed.into();
            self.inside(def, |r| r.initializer(item, value));
        }
    }

    /// Value of a variable declarator.
    fn initializer(&mut self, item: Node<'_>, expected: usize) -> usize {
        let value = children(item).into_iter().next_back();
        value
            .filter(|n| Some(*n) != item.child_by_field_name("name"))
            .filter(|n| n.kind() != "bracketed_argument_list")
            .map_or(0, |n| self.visit(n, expected))
    }

    fn accessors(&mut self, def: usize, node: Node<'_>, value: usize) {
        self.inside(def, |r| {
            r.returns.push((value, vec![]));
            for part in fields(node, "value") {
                r.visit(part, value);
            }
            let list = node.child_by_field_name("accessors");
            for accessor in list.map(children).into_iter().flatten() {
                r.attributes(accessor);
                r.block(|r| {
                    r.b.env.push(("value", value));
                    r.b.env.push(("field", value));
                    if let Some(body) = accessor.child_by_field_name("body") {
                        r.visit(body, value);
                    }
                });
            }
            r.returns.pop();
        });
    }

    fn generics(&mut self, def: usize, node: Node<'_>) {
        let list = child(node, "type_parameter_list");
        let mut own: Vec<(&str, Vec<usize>, bool)> = Vec::new();
        for item in list.map(children).into_iter().flatten() {
            self.attributes(item);
            if let Some(name) = item.child_by_field_name("name") {
                own.push((self.b.text(name), vec![], false));
            }
        }
        if own.is_empty() {
            return;
        }
        // Constraints can name the parameters.
        self.b.defs[def]["g"] = json!(own);
        for clause in children(node) {
            if clause.kind() != "type_parameter_constraints_clause" {
                continue;
            }
            let parts = children(clause);
            let name = parts.first().map_or("", |n| self.b.text(*n));
            for part in &parts[1..] {
                if self.b.text(*part) == "struct" {
                    own.iter_mut()
                        .filter(|g| g.0 == name)
                        .for_each(|g| g.2 = true);
                }
                let bound = part.child_by_field_name("type").map_or(0, |n| self.ty(n));
                if let Some(found) = own.iter_mut().find(|g| g.0 == name && bound != 0) {
                    found.1.push(bound);
                }
            }
        }
        self.b.defs[def]["g"] = json!(own);
    }

    /// Parameters as facts. Their names become local.
    fn parameters(&mut self, list: Node<'_>) -> Vec<Value> {
        let mut found = Vec::new();
        for item in children(list) {
            if item.kind() == "attribute_list" {
                self.all(item);
            }
            if item.kind() != "parameter" {
                continue;
            }
            self.attributes(item);
            let name = item.child_by_field_name("name");
            let name = name.map_or("", |n| self.b.text(n));
            let ty = item.child_by_field_name("type").map_or(0, |n| self.ty(n));
            let mut flags = 0;
            if has(item, "=") {
                flags |= OPTIONAL;
                let value = self.b.value(ty);
                if let Some(initial) = children(item).pop() {
                    self.visit(initial, value);
                }
            }
            if self.modifier(item, "this") {
                flags |= RECEIVER;
            }
            found.push((item.start_byte(), json!([name, ty, flags, null]), name, ty));
        }
        // A `params` parameter has no node of its own.
        if let (Some(ty), Some(name)) = (
            list.child_by_field_name("type"),
            list.child_by_field_name("name"),
        ) {
            let (row, text) = (self.ty(ty), self.b.text(name));
            let fact = json!([text, row, VARIADIC, null]);
            found.push((ty.start_byte(), fact, text, row));
        }
        found.sort_by_key(|p| p.0);
        for (_, _, name, ty) in &found {
            let value = self.b.value(*ty);
            self.b.env.push((name, value));
        }
        found.into_iter().map(|p| p.1).collect()
    }

    /// Generic parameters, parameters and result.
    fn signature(&mut self, def: usize, node: Node<'_>) -> usize {
        self.generics(def, node);
        let result = node
            .child_by_field_name("returns")
            .or_else(|| node.child_by_field_name("type"));
        let result = result.map_or(0, |n| self.ty(n));
        self.b.defs[def]["r"] = result.into();
        if let Some(list) = node.child_by_field_name("parameters") {
            self.b.defs[def]["a"] = self.parameters(list).into();
        }
        result
    }

    fn function(&mut self, def: usize, node: Node<'_>) {
        self.inside(def, |r| {
            let result = r.signature(def, node);
            r.b.defs[def]["o"] = r.modifier(node, "override").into();
            r.b.defs[def]["s"] = r.modifier(node, "static").into();
            let owner = r.b.defs[def]["p"]
                .as_u64()
                .map(|p| &r.b.defs[p as usize]["k"]);
            let hides = owner.is_some_and(|k| k == "class" || k == "struct");
            let open = ["public", "internal", "protected"];
            if hides && !open.iter().any(|m| r.modifier(node, m)) {
                r.b.defs[def]["h"] = true.into();
            }
            let mut expected = r.b.value(result);
            if r.modifier(node, "async") {
                expected = r.b.add(json!(["W", expected]));
            }
            if let Some(first) = child(node, "constructor_initializer") {
                r.all(first);
            }
            r.returns.push((expected, vec![]));
            for part in fields(node, "body") {
                r.visit(part, expected);
            }
            r.returns.pop();
        });
    }

    // Statements and expressions

    fn all(&mut self, node: Node<'_>) -> usize {
        for part in children(node) {
            self.visit(part, 0);
        }
        0
    }

    fn part(&mut self, node: Node<'_>, field: &str, expected: usize) -> usize {
        node.child_by_field_name(field)
            .map_or(0, |n| self.visit(n, expected))
    }

    fn declare(&mut self, name: Node<'_>, row: usize) {
        let text = self.b.text(name);
        if text != "_" {
            self.b.env.push((text, row));
        }
    }

    fn element(&mut self, row: usize) -> usize {
        self.wrap("E", row)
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

    /// Variables of a tuple on the left side of a value.
    fn deconstruct(&mut self, node: Node<'_>, value: usize) {
        match node.kind() {
            "tuple_expression" | "tuple_pattern" | "parenthesized_variable_designation" => {
                for (at, item) in children(node).into_iter().enumerate() {
                    let part = self.component(value, at);
                    self.deconstruct(item, part);
                }
            }
            "argument" => {
                if let Some(item) = children(node).pop() {
                    self.deconstruct(item, value);
                }
            }
            "declaration_expression" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let value = if ty == 0 { value } else { self.b.value(ty) };
                if let Some(name) = node.child_by_field_name("name") {
                    self.deconstruct_name(name, value);
                }
            }
            "identifier" if node.parent().is_some_and(|p| p.kind() == "tuple_pattern") => {
                self.declare(node, value);
            }
            _ => {
                self.visit(node, 0);
            }
        }
    }

    fn deconstruct_name(&mut self, name: Node<'_>, value: usize) {
        match name.kind() {
            "identifier" => self.declare(name, value),
            _ => self.deconstruct(name, value),
        }
    }

    /// Names that a pattern binds.
    fn pattern(&mut self, node: Node<'_>, subject: usize) {
        let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
        let own = if ty == 0 { subject } else { self.b.value(ty) };
        let name = node.child_by_field_name("name");
        match node.kind() {
            "declaration_pattern" | "recursive_pattern" | "var_pattern" | "list_pattern" => {
                let own = match node.kind() {
                    "recursive_pattern" => self.wrap("!", own),
                    _ => own,
                };
                for part in children(node) {
                    match part.kind() {
                        "property_pattern_clause" | "positional_pattern_clause" => {
                            let mut at = 0;
                            for item in children(part) {
                                let parts = children(item);
                                let Some(inner) = parts.last() else {
                                    continue;
                                };
                                let value = if parts.len() > 1 {
                                    self.property(own, parts[0])
                                } else {
                                    self.component(own, at)
                                };
                                at += 1;
                                self.pattern(*inner, value);
                            }
                        }
                        kind if kind.ends_with("_pattern") => {
                            let item = self.element(own);
                            self.pattern(part, item);
                        }
                        "parenthesized_variable_designation" => self.deconstruct(part, own),
                        _ => {}
                    }
                }
                if let Some(name) = name {
                    self.deconstruct_name(name, own);
                }
            }
            "constant_pattern" | "relational_pattern" => {
                for part in children(node) {
                    self.visit(part, 0);
                }
            }
            kind if kind.ends_with("_pattern") => {
                for part in children(node) {
                    if Some(part) != node.child_by_field_name("type") {
                        self.pattern(part, subject);
                    }
                }
            }
            "when_clause" => {
                self.all(node);
            }
            "discard" => {}
            _ => {
                self.visit(node, 0);
            }
        }
    }

    fn property(&mut self, owner: usize, path: Node<'_>) -> usize {
        let mut row = owner;
        for name in self.b.text(path).split('.') {
            row = self.member_of(row, name.trim(), None);
        }
        row
    }

    fn member_of(&mut self, owner: usize, name: &str, arity: Option<usize>) -> usize {
        match owner {
            0 => 0,
            _ => self.b.add(json!(["M", owner, name, arity, self.b.def])),
        }
    }

    fn simple_name(&self, node: Node<'_>) -> &'s str {
        self.b.text(child(node, "identifier").unwrap_or(node))
    }

    /// The simple name in a callee or member access, with its type arguments.
    fn simple(&mut self, node: Node<'_>) -> (&'s str, Option<Vec<usize>>) {
        match node.kind() {
            "generic_name" => {
                let mut path = Vec::new();
                let args = self.path(node, &mut path);
                (path.first().copied().unwrap_or_default(), Some(args))
            }
            _ => (self.b.text(node), None),
        }
    }

    /// Arguments of a call as rows and labels. Row `call` is reserved for it.
    fn arguments(&mut self, list: Node<'_>, call: usize) -> (Vec<usize>, Vec<Option<&'s str>>) {
        let (mut rows, mut labels) = (Vec::new(), Vec::new());
        for item in children(list) {
            if item.kind() != "argument" {
                continue;
            }
            let label = item.child_by_field_name("name");
            let value = children(item).into_iter().rev().find(|n| Some(*n) != label);
            let expected = match call {
                0 => 0,
                _ => self.b.add(json!(["X", call, rows.len()])),
            };
            labels.push(label.map(|n| self.b.text(n)));
            rows.push(value.map_or(0, |value| match value.kind() {
                "declaration_expression" => {
                    let ty = value.child_by_field_name("type").map_or(0, |n| self.ty(n));
                    let own = self.b.value(ty);
                    if let Some(name) = value.child_by_field_name("name") {
                        self.declare(name, if ty == 0 { expected } else { own });
                    }
                    own
                }
                _ => self.visit(value, expected),
            }));
        }
        (rows, labels)
    }

    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        self.block(|r| {
            let mut rows = Vec::new();
            let list = node.child_by_field_name("parameters");
            let single = list.filter(|l| l.kind() != "parameter_list");
            let items = match single {
                Some(only) => vec![only],
                None => list.map(children).unwrap_or_default(),
            };
            for (at, item) in items.into_iter().enumerate() {
                let ty = item.child_by_field_name("type").map_or(0, |n| r.ty(n));
                let row = match (ty, expected) {
                    (0, 0) => 0,
                    (0, _) => r.b.add(json!(["LP", expected, at])),
                    _ => r.b.value(ty),
                };
                rows.push(row);
                r.declare(item.child_by_field_name("name").unwrap_or(item), row);
            }
            let asynchronous = r.modifier(node, "async") || has(node, "async");
            let mut result = match expected {
                0 => 0,
                _ => r.b.add(json!(["R", expected])),
            };
            if asynchronous && result != 0 {
                result = r.b.add(json!(["W", result]));
            }
            r.returns.push((result, vec![]));
            let body = node
                .child_by_field_name("body")
                .or_else(|| child(node, "block"));
            let value = body.map_or(0, |n| r.visit(n, result));
            let returned = r.returns.pop().map_or(vec![], |r| r.1);
            // The kind of body limits the delegates that the lambda converts to.
            let (mut value, form) = match body.is_some_and(|b| b.kind() == "block") {
                false => (value, "value or void"),
                true if returned.is_empty() => {
                    let throws = body.is_some_and(|b| throws(b));
                    (0, if throws { "value or void" } else { "void" })
                }
                true => (r.known(returned), "value"),
            };
            if asynchronous {
                value = r.standard("Task", &[value]);
            }
            r.b.add(json!(["L", rows, value, form, asynchronous]))
        })
    }

    fn call(&mut self, node: Node<'_>) -> usize {
        let Some(function) = node.child_by_field_name("function") else {
            return self.all(node);
        };
        let row = self.b.reserve();
        let mut site = None;
        let mut given = None;
        let callee = match function.kind() {
            "identifier" | "generic_name" => {
                let (name, args) = self.simple(function);
                if name == "nameof" {
                    self.all(node);
                    return self.instance("String");
                }
                site = Some(self.b.site(node, "call", name));
                let arity = args.as_ref().map(Vec::len);
                given = args;
                match self.b.local(name) {
                    Some(local) => {
                        // Only a local function is called by its own name.
                        if self.b.rows[local][0] != "D" {
                            site = None;
                        }
                        local
                    }
                    None => self.b.add(json!(["N", self.b.def, name, arity])),
                }
            }
            "member_access_expression" | "conditional_access_expression" => {
                let binding = child(function, "member_binding_expression").unwrap_or(function);
                match binding.child_by_field_name("name") {
                    Some(name) => {
                        let (text, args) = self.simple(name);
                        site = Some(self.b.site(node, "call", text));
                        let mut owner = self.owner(function);
                        if function.kind() == "conditional_access_expression" {
                            owner = self.wrap("!", owner);
                        }
                        let arity = args.as_ref().map(Vec::len);
                        given = args;
                        self.member_of(owner, text, arity)
                    }
                    None => self.visit(function, 0),
                }
            }
            _ => self.visit(function, 0),
        };
        let list = node.child_by_field_name("arguments");
        let (rows, labels) = list.map_or((vec![], vec![]), |l| self.arguments(l, row));
        let given = given.unwrap_or_default();
        self.b.rows[row] = json!(["C", callee, rows, labels, given]);
        if let Some(site) = site {
            site(&mut self.b, row);
        }
        row
    }

    /// Receiver of a member access.
    fn owner(&mut self, node: Node<'_>) -> usize {
        let owner = node
            .child_by_field_name("expression")
            .or_else(|| node.child_by_field_name("condition"));
        owner.map_or(0, |n| self.visit(n, 0))
    }

    fn initialize(&mut self, node: Node<'_>, owner: usize) {
        for item in children(node) {
            if item.kind() != "assignment_expression" {
                // Array element, or arguments of `Add`.
                let call = self.b.reserve();
                let items = match item.kind() {
                    "initializer_expression" => children(item),
                    _ => vec![item],
                };
                let mut rows = Vec::new();
                for item in items {
                    let expected = self.b.add(json!(["X", call, rows.len()]));
                    rows.push(self.visit(item, expected));
                }
                let labels = vec![Value::Null; rows.len()];
                let add = self.member_of(owner, "Add", None);
                self.b.rows[call] = json!(["C", add, rows, labels, []]);
                continue;
            }
            let left = item.child_by_field_name("left");
            let field = match left {
                Some(name) if name.kind() == "identifier" => {
                    self.member_of(owner, self.b.text(name), None)
                }
                Some(other) => {
                    self.visit(other, 0);
                    0
                }
                None => 0,
            };
            match item.child_by_field_name("right") {
                Some(right) if right.kind() == "initializer_expression" => {
                    self.initialize(right, field);
                }
                Some(right) => {
                    self.visit(right, field);
                }
                None => {}
            }
        }
    }

    fn variables(&mut self, list: Node<'_>) {
        let ty = list.child_by_field_name("type").map_or(0, |n| self.ty(n));
        let value = self.b.value(ty);
        for item in children(list) {
            if item.kind() == "variable_declarator" {
                let own = self.initializer(item, value);
                let row = if ty == 0 { own } else { value };
                match item.child_by_field_name("name") {
                    Some(name) => self.declare(name, row),
                    None => {
                        if let Some(names) = child(item, "tuple_pattern") {
                            self.deconstruct(names, row);
                        }
                    }
                }
            }
        }
    }

    fn visit(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "identifier" => {
                let name = self.b.text(node);
                let row = match self.b.local(name) {
                    Some(row) => row,
                    None => {
                        let row = self.b.add(json!(["N", self.b.def, name, null]));
                        let member = node
                            .parent()
                            .filter(|p| p.kind() == "member_access_expression")
                            .and_then(|p| p.child_by_field_name("name"))
                            .filter(|m| *m != node)
                            .map(|m| self.simple_name(m));
                        let own = match member {
                            Some(member) => self.b.add(json!(["NM", row, member])),
                            None => row,
                        };
                        self.b.site(node, "name", name)(&mut self.b, own);
                        row
                    }
                };
                row
            }
            "generic_name" => {
                let (name, args) = self.simple(node);
                let args = args.unwrap_or_default();
                let row = self.b.add(json!(["T", self.b.def, name, args]));
                self.b.site(node, "name", name)(&mut self.b, row);
                row
            }
            "qualified_name"
            | "alias_qualified_name"
            | "predefined_type"
            | "array_type"
            | "nullable_type" => self.ty(node),
            "member_access_expression" => {
                let owner = self.owner(node);
                let Some(name) = node.child_by_field_name("name") else {
                    return 0;
                };
                let (text, args) = self.simple(name);
                let row = self.member_of(owner, text, args.map(|a| a.len()));
                self.b.site(name, "name", text)(&mut self.b, row);
                row
            }
            "conditional_access_expression" => {
                let owner = self.owner(node);
                let owner = self.wrap("!", owner);
                if let Some(binding) = child(node, "member_binding_expression") {
                    let Some(name) = binding.child_by_field_name("name") else {
                        return 0;
                    };
                    let (text, args) = self.simple(name);
                    return self.member_of(owner, text, args.map(|a| a.len()));
                }
                if let Some(binding) = child(node, "element_binding_expression") {
                    self.all(binding);
                    return self.b.add(json!(["I", owner]));
                }
                0
            }
            "invocation_expression" => self.call(node),
            "attribute" => {
                self.attribute(node);
                0
            }
            "object_creation_expression" => {
                let row = self.b.reserve();
                let ty = node.child_by_field_name("type");
                let mut path = Vec::new();
                if let Some(ty) = ty {
                    self.path(ty, &mut path);
                }
                let name = path.last().copied().unwrap_or_default();
                let site = self.b.site(node, "call", name);
                let made = ty.map_or(0, |n| self.ty(n));
                self.create(node, row, made);
                site(&mut self.b, row);
                row
            }
            "implicit_object_creation_expression" => {
                let row = self.b.reserve();
                let made = match expected {
                    0 => 0,
                    _ => self.b.add(json!(["#", expected])),
                };
                self.create(node, row, made);
                row
            }
            "anonymous_object_creation_expression" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                let mut name = None;
                let mut walk = node.walk();
                let parts: Vec<_> = node.children(&mut walk).collect();
                for (at, part) in parts.iter().enumerate() {
                    if parts.get(at + 1).is_some_and(|n| n.kind() == "=") {
                        name = Some(self.b.text(*part));
                    } else if part.is_named() && !part.kind().ends_with("comment") {
                        rows.push(self.visit(*part, 0));
                        let own = part.child_by_field_name("name").unwrap_or(*part);
                        names.push(name.take().unwrap_or_else(|| self.b.text(own)));
                    }
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "array_creation_expression" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let value = self.b.value(ty);
                if let Some(items) = child(node, "initializer_expression") {
                    self.initialize(items, value);
                }
                value
            }
            "implicit_array_creation_expression" => {
                let items = child(node, "initializer_expression");
                let item = self.element(expected);
                let items = items.map(children).into_iter().flatten();
                let rows = items.map(|n| self.visit(n, item)).collect();
                let item = self.known(rows);
                let ty = self.standard("Array", &[item]);
                self.b.value(ty)
            }
            "collection_expression" => {
                let item = self.element(expected);
                for part in children(node) {
                    for inner in children(part) {
                        self.visit(inner, item);
                    }
                }
                0
            }
            "expression_element" => {
                let part = children(node).pop();
                part.map_or(0, |n| self.visit(n, expected))
            }
            "lambda_expression" | "anonymous_method_expression" => self.lambda(node, expected),
            "await_expression" => {
                let part = children(node).pop();
                match part.map_or(0, |n| self.visit(n, 0)) {
                    0 => 0,
                    row => self.b.add(json!(["W", row])),
                }
            }
            "parenthesized_expression" | "checked_expression" | "ref_expression" => {
                let part = children(node).pop();
                part.map_or(0, |n| self.visit(n, expected))
            }
            "postfix_unary_expression" | "with_expression" => {
                let parts = children(node);
                let row = parts.first().map_or(0, |n| self.visit(*n, expected));
                for part in parts.iter().skip(1) {
                    self.initialize(*part, row);
                }
                row
            }
            "prefix_unary_expression" => {
                let part = children(node).pop();
                let row = part.map_or(0, |n| self.visit(n, 0));
                match self.b.text(node).as_bytes().first() {
                    Some(b'!') => self.instance("Boolean"),
                    Some(b'-' | b'+' | b'~') => row,
                    _ => 0,
                }
            }
            "cast_expression" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let value = self.b.value(ty);
                self.part(node, "value", value);
                value
            }
            "as_expression" => {
                self.part(node, "left", 0);
                let ty = node.child_by_field_name("right").map_or(0, |n| self.ty(n));
                self.b.value(ty)
            }
            "is_expression" => {
                self.part(node, "left", 0);
                if let Some(right) = node.child_by_field_name("right") {
                    self.ty(right);
                }
                self.instance("Boolean")
            }
            "is_pattern_expression" => {
                let subject = self.part(node, "expression", 0);
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.pattern(pattern, subject);
                }
                self.instance("Boolean")
            }
            "binary_expression" => {
                let operator = node.child_by_field_name("operator");
                let operator = operator.map_or("", |n| self.b.text(n));
                let left = self.part(node, "left", 0);
                let right = self.part(node, "right", if operator == "??" { left } else { 0 });
                match operator {
                    "??" => {
                        let left = self.wrap("!", left);
                        self.known(vec![left, right])
                    }
                    "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "is" => {
                        self.instance("Boolean")
                    }
                    "<<" | ">>" | ">>>" => left,
                    _ if left == 0 && right == 0 => 0,
                    _ => self.b.add(json!(["B", operator, left, right])),
                }
            }
            "conditional_expression" => {
                self.part(node, "condition", 0);
                let first = self.part(node, "consequence", expected);
                let second = self.part(node, "alternative", expected);
                self.known(vec![first, second])
            }
            "assignment_expression" => {
                let left = node.child_by_field_name("left");
                if let Some(names) = left.filter(|l| l.kind() == "tuple_expression") {
                    let value = self.part(node, "right", 0);
                    self.deconstruct(names, value);
                    return value;
                }
                if let Some(names) = left.filter(|l| l.kind() == "declaration_expression") {
                    let value = self.part(node, "right", 0);
                    self.deconstruct(names, value);
                    return value;
                }
                let left = self.part(node, "left", 0);
                self.part(node, "right", left);
                left
            }
            "switch_expression" => {
                let parts = children(node);
                let subject = parts.first().map_or(0, |n| self.visit(*n, 0));
                let mut rows = Vec::new();
                for arm in parts.iter().skip(1) {
                    let parts = children(*arm);
                    self.block(|r| {
                        for (at, part) in parts.iter().enumerate() {
                            if at + 1 == parts.len() {
                                rows.push(r.visit(*part, expected));
                            } else {
                                r.pattern(*part, subject);
                            }
                        }
                    });
                }
                self.known(rows)
            }
            "element_access_expression" => {
                let owner = self.owner(node);
                let list = node.child_by_field_name("subscript");
                let mut slice = false;
                if let Some(list) = list {
                    self.arguments(list, 0);
                    slice = children(list)
                        .iter()
                        .any(|a| child(*a, "range_expression").is_some());
                }
                match (owner, slice) {
                    (0, _) | (_, true) => owner,
                    _ => self.b.add(json!(["I", owner])),
                }
            }
            "tuple_expression" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                for (at, item) in children(node).into_iter().enumerate() {
                    let label = item.child_by_field_name("name");
                    let value = children(item).into_iter().rev().find(|n| Some(*n) != label);
                    let part = self.component(expected, at);
                    rows.push(value.map_or(0, |n| self.visit(n, part)));
                    names.push(label.or(value).map_or("", |n| {
                        self.b.text(n.child_by_field_name("name").unwrap_or(n))
                    }));
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "string_literal" | "verbatim_string_literal" | "raw_string_literal" => {
                if !self.b.text(node).ends_with("u8") {
                    return self.instance("String");
                }
                let byte = self.standard("Byte", &[]);
                let span = self.standard("ReadOnlySpan", &[byte]);
                self.b.value(span)
            }
            "interpolated_string_expression" => {
                self.all(node);
                self.instance("String")
            }
            "integer_literal" => {
                let text = self.b.text(node).to_ascii_lowercase();
                let hex = text.starts_with("0x");
                let name = match (text.ends_with('l'), text.contains('u')) {
                    (true, true) => "UInt64",
                    (true, _) => "Int64",
                    (_, true) if !hex || text.ends_with('u') => "UInt32",
                    _ => {
                        // The smallest type that holds the value.
                        let digits = text.replace('_', "");
                        let value = match digits.strip_prefix("0x") {
                            Some(hex) => u64::from_str_radix(hex, 16),
                            None => digits.parse(),
                        };
                        match value.unwrap_or_default() {
                            0..=0x7fff_ffff => "Int32",
                            0x8000_0000..=0xffff_ffff => "UInt32",
                            0x1_0000_0000..=0x7fff_ffff_ffff_ffff => "Int64",
                            _ => "UInt64",
                        }
                    }
                };
                self.instance(name)
            }
            "real_literal" => {
                let name = match self.b.text(node).as_bytes().last() {
                    Some(b'f' | b'F') => "Single",
                    Some(b'm' | b'M') => "Decimal",
                    _ => "Double",
                };
                self.instance(name)
            }
            "boolean_literal" => self.instance("Boolean"),
            "character_literal" => self.instance("Char"),
            "null_literal" => self.b.add(json!(["null"])),
            "default_expression" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                match ty {
                    0 => expected,
                    _ => self.b.value(ty),
                }
            }
            "typeof_expression" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.ty(ty);
                }
                self.instance("Type")
            }
            "sizeof_expression" => self.instance("Int32"),
            "this" | "this_expression" => match self.class {
                Some(class) => self.b.add(json!(["this", class])),
                None => 0,
            },
            "base" | "base_expression" => match self.class {
                Some(class) => self.b.add(json!(["base", class])),
                None => 0,
            },
            "query_expression" => self.query(node),
            "declaration_expression" => {
                self.deconstruct(node, 0);
                0
            }

            "block" | "switch_section" => self.block(|r| {
                for part in children(node) {
                    r.local_function(part);
                }
                for part in children(node) {
                    if node.kind() == "switch_section" && part.kind().ends_with("_pattern") {
                        let subject = r
                            .returns
                            .last()
                            .map_or(0, |_| r.b.local("switch").unwrap_or(0));
                        r.pattern(part, subject);
                    } else {
                        r.visit(part, 0);
                    }
                }
                0
            }),
            "arrow_expression_clause" => {
                let part = children(node).pop();
                let row = part.map_or(0, |n| self.visit(n, expected));
                if let Some(outer) = self.returns.last_mut() {
                    outer.1.push(row);
                }
                row
            }
            "variable_declaration" => {
                self.variables(node);
                0
            }
            "local_function_statement" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return 0;
                };
                if let Some(row) = self.b.local(self.b.text(name)) {
                    let def = self.b.rows[row][1].as_u64().unwrap_or_default();
                    self.attributes(node);
                    if self.b.rows[row][0] == "D" {
                        self.function(def as usize, node);
                    }
                }
                0
            }
            "foreach_statement" => self.block(|r| {
                let list = r.part(node, "right", 0);
                let ty = node.child_by_field_name("type").map_or(0, |n| r.ty(n));
                let item = if ty == 0 {
                    r.element(list)
                } else {
                    r.b.value(ty)
                };
                if let Some(left) = node.child_by_field_name("left") {
                    r.deconstruct_name(left, item);
                }
                r.part(node, "body", 0)
            }),
            "for_statement" | "using_statement" | "fixed_statement" | "catch_clause"
            | "lock_statement" => self.block(|r| r.all(node)),
            "catch_declaration" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let value = self.b.value(ty);
                if let Some(name) = node.child_by_field_name("name") {
                    self.declare(name, value);
                }
                0
            }
            "switch_statement" => self.block(|r| {
                let subject = r.part(node, "value", 0);
                r.b.env.push(("switch", subject));
                r.part(node, "body", 0)
            }),
            "return_statement" => {
                let expected = self.returns.last().map_or(0, |r| r.0);
                let part = children(node).pop();
                if let Some(value) = part {
                    let row = self.visit(value, expected);
                    if let Some(outer) = self.returns.last_mut() {
                        outer.1.push(row);
                    }
                }
                0
            }
            "yield_statement" => {
                let list = self.returns.last().map_or(0, |r| r.0);
                let item = self.element(list);
                let part = children(node).pop();
                if let Some(value) = part {
                    self.visit(value, item);
                }
                0
            }
            _ => self.all(node),
        }
    }

    fn create(&mut self, node: Node<'_>, row: usize, made: usize) {
        let list = child(node, "argument_list");
        let (rows, labels) = list.map_or((vec![], vec![]), |l| self.arguments(l, row));
        self.b.rows[row] = json!(["C", made, rows, labels, []]);
        if let Some(items) = child(node, "initializer_expression") {
            self.initialize(items, row);
        }
    }

    /// Local functions are visible in the whole block.
    fn local_function(&mut self, node: Node<'_>) {
        if node.kind() == "local_function_statement" {
            if let Some(name) = node.child_by_field_name("name") {
                let def = self.b.define(self.b.text(name), "func", node);
                let row = self.b.add(json!(["D", def]));
                self.declare(name, row);
            }
        }
    }

    fn query(&mut self, node: Node<'_>) -> usize {
        self.block(|r| {
            let mut result = 0;
            for clause in children(node) {
                let parts = children(clause);
                let name = clause
                    .child_by_field_name("name")
                    .or_else(|| parts.first().copied().filter(|n| n.kind() == "identifier"));
                match clause.kind() {
                    "from_clause" | "join_clause" => {
                        let ty = clause.child_by_field_name("type").map_or(0, |n| r.ty(n));
                        let rest = parts.iter().filter(|n| {
                            Some(**n) != name && Some(**n) != clause.child_by_field_name("type")
                        });
                        let rows: Vec<_> = rest.map(|n| r.visit(*n, 0)).collect();
                        let item = match ty {
                            0 => r.element(rows.first().copied().unwrap_or(0)),
                            _ => r.b.value(ty),
                        };
                        if let Some(name) = name {
                            r.declare(name, item);
                        }
                    }
                    "let_clause" => {
                        let value = parts.last().map_or(0, |n| r.visit(*n, 0));
                        if let Some(name) = name {
                            r.declare(name, value);
                        }
                    }
                    "select_clause" => {
                        let value = parts.last().map_or(0, |n| r.visit(*n, 0));
                        let ty = r.standard("IEnumerable", &[value]);
                        result = r.b.value(ty);
                    }
                    "identifier" => r.declare(clause, 0),
                    _ => {
                        r.all(clause);
                    }
                }
            }
            result
        })
    }
}
