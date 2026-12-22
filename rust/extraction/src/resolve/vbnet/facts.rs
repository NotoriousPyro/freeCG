// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations and typed expressions of a VB.NET file, see `nominal::build`.
//!
//! Names match in any letter case, so facts have them in lower case. `i` is the name of
//! the graph node if that differs. A module is a class with `x`.

use super::super::csharp::nominal::build::{
    child, children, fields, Builder, OPTIONAL, RECEIVER, VARIADIC,
};
use crate::value::{json, Value};
use tree_sitter::Node;

pub(crate) fn annotate(file: &mut Value, src: &str, root: Node<'_>) {
    // The same length, so that places in the tree fit both.
    let low = src.to_ascii_lowercase();
    let mut reader = Reader {
        b: Builder::new(src),
        low: &low,
        class: None,
        own: "",
        returns: Vec::new(),
        withs: Vec::new(),
        uses: Vec::new(),
    };
    reader.members(root);
    let uses = std::mem::take(&mut reader.uses);
    reader.b.finish(file);
    file["nominal"]["uses"] = uses.into();
}

struct Reader<'s> {
    b: Builder<'s>,
    /// The source in lower case.
    low: &'s str,
    /// Innermost type declaration.
    class: Option<usize>,
    /// Name of the function around the current node, which is also its result.
    own: &'s str,
    /// Expected type and results of the functions around the current node.
    returns: Vec<(usize, Vec<usize>)>,
    /// Values of the `With` blocks around the current node.
    withs: Vec<usize>,
    /// `Imports` as [alias, path row, path].
    uses: Vec<Value>,
}

/// Name in facts. Those that the index gives a meaning of its own start upper-case.
pub(super) fn fold(name: &str) -> &str {
    match name {
        "init" => "Init",
        "call" => "Call",
        "implicit" => "Implicit",
        "invoke" => "Invoke",
        other => other,
    }
}

/// Framework name of a keyword type.
fn predefined(name: &str) -> &'static str {
    match name {
        "integer" => "Int32",
        "uinteger" => "UInt32",
        "long" => "Int64",
        "ulong" => "UInt64",
        "short" => "Int16",
        "ushort" => "UInt16",
        "byte" => "Byte",
        "sbyte" => "SByte",
        "string" => "String",
        "boolean" => "Boolean",
        "char" => "Char",
        "double" => "Double",
        "single" => "Single",
        "decimal" => "Decimal",
        "date" => "DateTime",
        _ => "Object",
    }
}

/// Type character after a name or number.
fn suffix(text: &str) -> Option<&'static str> {
    Some(match text.chars().last()? {
        '%' => "Int32",
        '&' => "Int64",
        '!' => "Single",
        '#' => "Double",
        '@' => "Decimal",
        '$' => "String",
        _ => return None,
    })
}

/// Statements in which a declaration is visible.
fn is_block(kind: &str) -> bool {
    matches!(
        kind,
        "for_statement"
            | "for_each_statement"
            | "with_statement"
            | "using_statement"
            | "try_statement"
            | "catch_block"
            | "finally_block"
            | "elseif_clause"
            | "else_clause"
            | "case_clause"
            | "case_else_clause"
            | "do_statement"
            | "while_statement"
            | "synclock_statement"
            | "if_statement"
            | "query_expression"
    )
}

impl<'s> Reader<'s> {
    fn standard(&mut self, name: &str, args: &[usize]) -> usize {
        self.b.add(json!(["S", name, args]))
    }

    fn instance(&mut self, name: &str) -> usize {
        let ty = self.standard(name, &[]);
        self.b.value(ty)
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!([operation, row])),
        }
    }

    /// Name of a node as facts have it, without brackets and type character.
    fn name(&self, node: Node<'_>) -> &'s str {
        let text = self.low[node.byte_range()].trim_matches(['[', ']']);
        fold(text.trim_end_matches(['%', '&', '!', '#', '@', '$', '?']))
    }

    /// Name of a node as a site has it.
    fn spelling(&self, node: Node<'_>) -> &'s str {
        let text = &self.b.src[node.byte_range()];
        let plain = text.chars().all(|c| c == '_' || c.is_alphanumeric());
        if plain {
            text
        } else {
            ""
        }
    }

    fn modifier(&self, node: Node<'_>, name: &str) -> bool {
        let own = children(node).into_iter();
        own.filter(|n| n.kind() == "member_modifier").any(|n| {
            self.low[n.byte_range()]
                .split_whitespace()
                .any(|w| w == name)
        })
    }

    /// Whether a keyword is in front of the name of a declaration.
    fn keyword(&self, node: Node<'_>, name: &str) -> bool {
        let end = node
            .child_by_field_name("name")
            .map_or(node.end_byte(), |n| n.start_byte());
        let mut words = self.low[node.start_byte()..end].split_whitespace();
        words.any(|w| w == name)
    }

    fn define(&mut self, name: &str, kind: &str, at: Node<'_>, spelling: &str) -> usize {
        let def = self.b.define(name, kind, at);
        if name != spelling {
            self.b.defs[def]["i"] = spelling.into();
        }
        def
    }

    /// Define what the `name` of a node says.
    fn named(&mut self, node: Node<'_>, kind: &str) -> usize {
        let name = node.child_by_field_name("name");
        let spelling = name.map_or("", |n| &self.b.src[n.byte_range()]);
        self.define(name.map_or("", |n| self.name(n)), kind, node, spelling)
    }

    // Types

    /// Dotted path and type arguments of a type name.
    fn path(&mut self, node: Node<'_>, path: &mut Vec<&'s str>) -> Vec<usize> {
        match node.kind() {
            "qualified_name" => {
                if let Some(left) = node.child_by_field_name("qualifier") {
                    self.path(left, path);
                    if left.kind() == "simple_name" || left.kind() == "qualified_name" {
                        let row = self.b.add(json!(["T", self.b.def, path.join("."), []]));
                        let last = left.child_by_field_name("name").unwrap_or(left);
                        let spelling = self.spelling(last);
                        self.b.site(left, "name", spelling)(&mut self.b, row);
                    }
                }
                node.child_by_field_name("name")
                    .map_or(vec![], |name| self.path(name, path))
            }
            "global_qualified_name" => {
                path.push("global");
                let name = children(node).pop();
                name.map_or(vec![], |name| self.path(name, path))
            }
            "generic_name" => {
                path.extend(node.child_by_field_name("name").map(|n| self.name(n)));
                child(node, "type_argument_list").map_or(vec![], |list| self.type_arguments(list))
            }
            _ => {
                path.push(self.name(node));
                vec![]
            }
        }
    }

    fn type_arguments(&mut self, list: Node<'_>) -> Vec<usize> {
        let args: Vec<_> = children(list).into_iter().map(|a| self.ty(a)).collect();
        match args.is_empty() {
            // `GetType(Map(Of ,))`
            true => vec![0; self.low[list.byte_range()].matches(',').count() + 1],
            false => args,
        }
    }

    /// The simple name at the end of a type name.
    fn last<'t>(&self, node: Node<'t>) -> Node<'t> {
        let mut node = node;
        while let Some(next) = node
            .child_by_field_name("name")
            .or_else(|| (node.kind() == "global_qualified_name").then(|| children(node).pop())?)
        {
            node = next;
        }
        node
    }

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "predefined_type" => {
                let name = predefined(&self.low[node.byte_range()]);
                self.standard(name, &[])
            }
            "identifier"
            | "simple_name"
            | "qualified_name"
            | "generic_name"
            | "global_qualified_name" => {
                let spelling = self.spelling(self.last(node));
                let site = self.b.site(node, "name", spelling);
                let mut path = Vec::new();
                let args = self.path(node, &mut path);
                let row = self.b.add(json!(["T", self.b.def, path.join("."), args]));
                site(&mut self.b, row);
                row
            }
            "array_type" => {
                let item = node.child_by_field_name("element_type");
                let item = item.map_or(0, |n| self.ty(n));
                self.standard("Array", &[item])
            }
            "tuple_type" => {
                let (mut types, mut names) = (Vec::new(), Vec::new());
                for item in children(node) {
                    let ty = item.child_by_field_name("type").unwrap_or(item);
                    types.push(self.ty(ty));
                    let name = item.child_by_field_name("name");
                    names.push(name.map_or("", |n| self.name(n)));
                }
                self.b.add(json!(["(", types, names]))
            }
            "nullable_type" => {
                let inner = children(node).pop().map_or(0, |n| self.ty(n));
                self.wrap("?", inner)
            }
            _ => 0,
        }
    }

    /// Type of a variable, parameter, property or function, if it is written. The value
    /// of `As New` is visited.
    fn declared(&mut self, node: Node<'_>) -> usize {
        let clause = child(node, "as_clause");
        let mut ty = 0;
        for part in clause.map(children).into_iter().flatten() {
            ty = match part.kind() {
                "object_creation_expression" | "array_creation_expression" => {
                    let made = self.visit(part, 0);
                    self.wrap("#", made)
                }
                "attribute_list" => {
                    self.all(part);
                    ty
                }
                _ => self.ty(part),
            };
        }
        let name = node.child_by_field_name("name");
        let text = name.map_or("", |n| &self.low[n.byte_range()]);
        if ty == 0 {
            ty = suffix(text).map_or(0, |name| self.standard(name, &[]));
        }
        if ty != 0 && text.ends_with('?') {
            ty = self.wrap("?", ty);
        }
        let bounds = fields(node, "bounds");
        for bound in &bounds {
            self.visit(*bound, 0);
        }
        if child(node, "array_rank_specifier").is_some() || !bounds.is_empty() {
            ty = self.standard("Array", &[ty]);
        }
        ty
    }

    // Declarations

    fn members(&mut self, node: Node<'_>) {
        let mut default = false;
        for member in children(node) {
            // `Default` reads like a label in front of the property.
            if member.kind() == "labeled_statement" {
                default = child(member, "identifier").is_some_and(|n| self.name(n) == "default");
                continue;
            }
            self.member(member, std::mem::take(&mut default));
        }
    }

    /// Attributes of a declaration.
    fn attributes(&mut self, node: Node<'_>) {
        for list in children(node) {
            if list.kind() == "attribute_list" {
                self.all(list);
            }
        }
    }

    /// `<Name(value, Property:=value)>`. The class can have `Attribute` after its name.
    fn attribute(&mut self, node: Node<'_>) {
        if let Some(name) = node.child_by_field_name("name") {
            let mut path = Vec::new();
            let args = self.path(name, &mut path);
            let row = self.b.add(json!(["AT", self.b.def, path.join("."), args]));
            let spelling = self.spelling(self.last(name));
            self.b.site(name, "name", spelling)(&mut self.b, row);
        }
        for list in children(node) {
            if list.kind() == "attribute_argument_list" {
                self.arguments(children(list), 0);
            }
        }
    }

    fn member(&mut self, node: Node<'_>, default: bool) {
        let kind = node.kind();
        match kind {
            "imports_statement" => return self.import(node),
            "option_statement"
            | "empty_statement"
            | "preprocessor_directive"
            | "inherits_statement"
            | "implements_statement" => return,
            _ => self.attributes(node),
        }
        match kind {
            "namespace_declaration" => {
                let mut path = Vec::new();
                let name = node.child_by_field_name("name");
                if let Some(name) = name {
                    for part in self.low[name.byte_range()].split('.') {
                        path.push(part.trim().trim_matches(['[', ']']));
                    }
                }
                let spelling = name.map_or("", |n| &self.b.src[n.byte_range()]);
                let def = self.define(&path.join("."), "ns", node, spelling);
                self.inside(def, |r| r.members(node));
            }
            "class_declaration" => self.class(node, "class"),
            "module_declaration" => self.class(node, "module"),
            "structure_declaration" => self.class(node, "struct"),
            "interface_declaration" => self.class(node, "interface"),
            "enum_declaration" => {
                let def = self.named(node, "enum");
                self.b.defs[def]["b"] = json!([self.standard("Enum", &[])]);
                let value = self.b.add(json!(["this", def]));
                self.inside(def, |r| {
                    for item in children(node) {
                        if item.kind() == "enum_member_declaration" {
                            r.attributes(item);
                            let member = r.named(item, "field");
                            r.b.defs[member]["t"] = value.into();
                            r.b.defs[member]["s"] = true.into();
                            if let Some(value) = item.child_by_field_name("value") {
                                r.visit(value, 0);
                            }
                        }
                    }
                });
            }
            "delegate_declaration" => {
                let def = self.named(node, "delegate");
                self.inside(def, |r| r.signature(def, node));
            }
            "field_declaration" => {
                let fixed = self.modifier(node, "shared") || self.modifier(node, "const");
                let list = children(node);
                let items = list
                    .into_iter()
                    .filter(|n| n.kind() == "variable_declarator");
                let items: Vec<_> = items.collect();
                self.variables(&items, |r, item, row| {
                    let def = r.named(item, "field");
                    r.b.defs[def]["t"] = row.into();
                    r.b.defs[def]["s"] = fixed.into();
                });
            }
            "property_declaration"
            | "interface_property_declaration"
            | "abstract_property_declaration" => self.property(node, default),
            "event_declaration" | "custom_event_declaration" | "interface_event_declaration" => {
                let def = self.named(node, "field");
                self.b.defs[def]["s"] = self.modifier(node, "shared").into();
                let list = node.child_by_field_name("parameters");
                let mut ty = self.declared(node);
                if let Some(list) = list {
                    let own = self.inside(def, |r| r.parameters(list));
                    let types: Vec<_> = own.iter().map(|p| p[1].clone()).collect();
                    let void = self.standard("Void", &[]);
                    ty = self.b.add(json!(["K", types, void]));
                }
                self.b.defs[def]["t"] = self.b.value(ty).into();
                self.implements(node, ty);
                self.inside(def, |r| {
                    for accessor in children(node) {
                        if accessor.kind() == "event_accessor" {
                            r.body(accessor, 0);
                        }
                    }
                });
            }
            "constructor_declaration" => {
                let kind = if self.modifier(node, "shared") {
                    "init"
                } else {
                    "ctor"
                };
                let def = self.define("new", kind, node, "New");
                self.function(def, node);
            }
            "operator_declaration" => {
                let list = node.child_by_field_name("parameters");
                let end = list.map_or(node.end_byte(), |n| n.start_byte());
                let head = &self.low[node.start_byte()..end];
                let operator = head.rsplit("operator").next().unwrap_or_default().trim();
                let name = match operator {
                    "ctype" => "implicit".into(),
                    _ => format!("op{operator}"),
                };
                let def = self.define(&name, "method", node, "");
                self.function(def, node);
            }
            "method_declaration"
            | "external_method_declaration"
            | "interface_method_declaration"
            | "abstract_method_declaration" => {
                let def = self.named(node, "method");
                self.function(def, node);
            }
            _ => {
                if kind.ends_with("statement") || kind.ends_with("expression") {
                    self.visit(node, 0);
                } else {
                    self.members(node);
                }
            }
        }
    }

    fn import(&mut self, node: Node<'_>) {
        let alias = node.child_by_field_name("alias");
        let target = node.child_by_field_name("namespace");
        let target =
            target.or_else(|| children(node).into_iter().rev().find(|n| Some(*n) != alias));
        let Some(target) = target else {
            return;
        };
        let mut path = Vec::new();
        let args = self.path(target, &mut path);
        let path = path.join(".");
        let row = self.b.add(json!(["T", null, path, args]));
        let spelling = self.spelling(self.last(target));
        self.b.site(target, "name", spelling)(&mut self.b, row);
        self.uses
            .push(json!([alias.map(|n| self.name(n)), row, path]));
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

    fn class(&mut self, node: Node<'_>, kind: &str) {
        let module = kind == "module";
        let def = self.named(node, if module { "class" } else { kind });
        if module {
            self.b.defs[def]["x"] = true.into();
        }
        let env = std::mem::take(&mut self.b.env);
        let class = self.class.replace(def);
        self.inside(def, |r| {
            r.generics(def, node);
            let mut bases = Vec::new();
            for part in children(node) {
                if matches!(part.kind(), "inherits_statement" | "implements_statement") {
                    bases.extend(children(part).into_iter().map(|b| r.ty(b)));
                }
            }
            bases.retain(|b| *b != 0);
            r.b.defs[def]["b"] = bases.into();
            r.members(node);
        });
        self.class = class;
        self.b.env = env;
    }

    /// Declarators of one statement. Names without a type have that of the next one.
    fn variables(
        &mut self,
        items: &[Node<'_>],
        mut declare: impl FnMut(&mut Self, Node<'_>, usize),
    ) {
        let mut waiting = Vec::new();
        for (at, &item) in items.iter().enumerate() {
            let value = item.child_by_field_name("initializer");
            let typed = child(item, "as_clause").is_some();
            let ty = self.declared(item);
            if ty == 0 && !typed && value.is_none() && at + 1 < items.len() {
                waiting.push(item);
                continue;
            }
            let own = self.b.value(ty);
            let given = value.map_or(0, |n| self.visit(n, own));
            let row = match (own, value) {
                (0, Some(_)) => given,
                (0, None) => self.instance("Object"),
                _ => own,
            };
            for item in waiting.drain(..) {
                declare(self, item, own);
            }
            declare(self, item, row);
        }
    }

    fn property(&mut self, node: Node<'_>, default: bool) {
        let list = node.child_by_field_name("parameters");
        let def = self.named(node, if list.is_some() { "method" } else { "field" });
        self.b.defs[def]["s"] = self.modifier(node, "shared").into();
        self.b.defs[def]["o"] = self.modifier(node, "overrides").into();
        if self.modifier(node, "private") {
            self.b.defs[def]["h"] = true.into();
        }
        let mut ty = self.declared(node);
        if ty == 0 {
            ty = self.standard("Object", &[]);
        }
        let value = self.b.value(ty);
        let name = self.name_of(node);
        let own = std::mem::replace(&mut self.own, name);
        self.inside(def, |r| {
            let parameters = list.map_or(vec![], |l| r.parameters(l));
            r.b.defs[def]["a"] = parameters.clone().into();
            r.b.defs[def]["r"] = ty.into();
            r.b.defs[def]["t"] = value.into();
            let types: Vec<_> = parameters.iter().map(|p| p[1].clone()).collect();
            let shape = r.b.add(json!(["K", types, ty]));
            r.implements(node, shape);
            if let Some(first) = node.child_by_field_name("initializer") {
                r.visit(first, value);
            }
            for accessor in children(node) {
                match accessor.kind() {
                    "property_getter" => r.block(|r| {
                        r.b.env.push((r.own, value));
                        r.body(accessor, value);
                    }),
                    "property_setter" => r.block(|r| {
                        r.b.env.push(("value", value));
                        r.body(accessor, 0);
                    }),
                    _ => {}
                }
            }
        });
        self.own = own;
        if default {
            let index = self.define("[]", "method", node, "");
            self.b.defs[index]["a"] = self.b.defs[def]["a"].clone();
            self.b.defs[index]["r"] = ty.into();
        }
    }

    /// Name of a declaration.
    fn name_of(&self, node: Node<'_>) -> &'s str {
        node.child_by_field_name("name")
            .map_or("", |n| self.name(n))
    }

    /// `Implements I.M` of a member with the type `shape`.
    fn implements(&mut self, node: Node<'_>, shape: usize) {
        let list = child(node, "implements_member_clause");
        for item in list.map(children).into_iter().flatten() {
            let (Some(owner), Some(name)) = (
                item.child_by_field_name("qualifier"),
                item.child_by_field_name("name"),
            ) else {
                continue;
            };
            // `Handles b.Click` after it reads like more of the list.
            if item.has_error() || self.low[owner.byte_range()].starts_with("mybase") {
                break;
            }
            let owner = self.ty(owner);
            let row = self.member_of(owner, self.name(name), None);
            let row = self.b.add(json!(["A", row, shape]));
            self.b.site(name, "name", self.spelling(name))(&mut self.b, row);
        }
    }

    fn generics(&mut self, def: usize, node: Node<'_>) {
        let list = child(node, "type_parameter_list");
        let items: Vec<_> = list.map(children).unwrap_or_default();
        let mut own: Vec<(&str, Vec<usize>, bool)> = items
            .iter()
            .filter(|n| n.kind() == "type_parameter")
            .map(|n| (self.name_of(*n), vec![], false))
            .collect();
        if own.is_empty() {
            return;
        }
        // Constraints can name the parameters.
        self.b.defs[def]["g"] = json!(own);
        let items = items.iter().filter(|n| n.kind() == "type_parameter");
        for (at, item) in items.enumerate() {
            let clause = child(*item, "type_parameter_constraints_clause");
            for bound in clause.map(children).into_iter().flatten() {
                own[at].2 |= &self.low[bound.byte_range()] == "structure";
                let ty = children(bound).pop().map_or(0, |n| self.ty(n));
                if ty != 0 {
                    own[at].1.push(ty);
                }
            }
        }
        self.b.defs[def]["g"] = json!(own);
    }

    /// Parameters as facts. Their names become local.
    fn parameters(&mut self, list: Node<'_>) -> Vec<Value> {
        let mut found = Vec::new();
        for item in children(list) {
            if item.kind() != "parameter" {
                continue;
            }
            self.attributes(item);
            let name = self.name_of(item);
            let mut ty = self.declared(item);
            if ty == 0 {
                ty = self.standard("Object", &[]);
            }
            let mut flags = 0;
            let value = self.b.value(ty);
            if self.keyword(item, "optional") {
                flags |= OPTIONAL;
            }
            if self.keyword(item, "paramarray") {
                flags |= VARIADIC;
            }
            if let Some(first) = item.child_by_field_name("default_value") {
                self.visit(first, value);
            }
            found.push(json!([name, ty, flags, null]));
            self.b.env.push((name, value));
        }
        found
    }

    /// Generic parameters, parameters and result.
    fn signature(&mut self, def: usize, node: Node<'_>) {
        self.generics(def, node);
        let result = match self.declared(node) {
            0 if self.keyword(node, "sub") || node.kind() == "constructor_declaration" => {
                self.standard("Void", &[])
            }
            0 => self.standard("Object", &[]),
            ty => ty,
        };
        self.b.defs[def]["r"] = result.into();
        if let Some(list) = node.child_by_field_name("parameters") {
            self.b.defs[def]["a"] = self.parameters(list).into();
        }
    }

    fn function(&mut self, def: usize, node: Node<'_>) {
        let extension = children(node).into_iter().any(|list| {
            list.kind() == "attribute_list"
                && children(list).into_iter().any(|a| {
                    let name = a.child_by_field_name("name").map(|n| self.last(n));
                    name.is_some_and(|n| matches!(self.name(n), "extension" | "extensionattribute"))
                })
        });
        let name = self.name_of(node);
        let own = std::mem::replace(&mut self.own, name);
        self.inside(def, |r| {
            r.signature(def, node);
            if extension && r.b.defs[def]["a"][0].is_array() {
                r.b.defs[def]["a"][0][2] = RECEIVER.into();
            }
            r.b.defs[def]["o"] = r.modifier(node, "overrides").into();
            let module = r.class.is_some_and(|c| r.b.defs[c]["x"] == true);
            r.b.defs[def]["s"] = (module || r.modifier(node, "shared")).into();
            if r.modifier(node, "private") {
                r.b.defs[def]["h"] = true.into();
            }
            let result = r.b.defs[def]["r"].as_u64().unwrap_or_default() as usize;
            let types = r.b.defs[def]["a"].as_array().into_iter().flatten();
            let types: Vec<_> = types.map(|p| p[1].clone()).collect();
            let shape = r.b.add(json!(["K", types, result]));
            r.implements(node, shape);
            let mut expected = r.b.value(result);
            if !r.keyword(node, "sub") && !r.own.is_empty() {
                r.b.env.push((r.own, expected));
            }
            if r.modifier(node, "async") {
                expected = r.b.add(json!(["W", expected]));
            }
            r.body(node, expected);
        });
        self.own = own;
    }

    /// Statements that are direct children of a declaration.
    fn body(&mut self, node: Node<'_>, expected: usize) {
        let withs = std::mem::take(&mut self.withs);
        self.returns.push((expected, vec![]));
        self.block(|r| {
            if let Some(list) =
                child(node, "parameter_list").filter(|_| node.kind() == "event_accessor")
            {
                r.parameters(list);
            }
            for part in children(node) {
                match part.kind() {
                    "parameter" => {
                        let ty = r.declared(part);
                        let value = r.b.value(ty);
                        if value != 0 {
                            r.b.env.push((r.name_of(part), value));
                        }
                    }
                    "attribute_list"
                    | "member_modifier"
                    | "identifier"
                    | "parameter_list"
                    | "type_parameter_list"
                    | "as_clause"
                    | "implements_member_clause"
                    | "handles_clause" => {}
                    _ => {
                        r.visit(part, 0);
                    }
                }
            }
        });
        self.returns.pop();
        self.withs = withs;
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

    fn known(&mut self, rows: Vec<usize>) -> usize {
        let rows: Vec<_> = rows.into_iter().filter(|r| *r != 0).collect();
        match rows[..] {
            [] => 0,
            [only] => only,
            _ => self.b.add(json!(["U", rows])),
        }
    }

    fn member_of(&mut self, owner: usize, name: &str, arity: Option<usize>) -> usize {
        match owner {
            0 => 0,
            _ => self.b.add(json!(["M", owner, name, arity, self.b.def])),
        }
    }

    /// Arguments of a call as rows and labels. Row `call` is reserved for it.
    fn arguments(
        &mut self,
        list: Vec<Node<'_>>,
        call: usize,
    ) -> (Vec<usize>, Vec<Option<&'s str>>) {
        let (mut rows, mut labels) = (Vec::new(), Vec::new());
        for item in list {
            let named = item.kind() == "named_argument";
            let value = match named {
                true => item.child_by_field_name("value"),
                false => Some(item),
            };
            labels.push(
                item.child_by_field_name("name")
                    .filter(|_| named)
                    .map(|n| self.name(n)),
            );
            let expected = match call {
                0 => 0,
                _ => self.b.add(json!(["X", call, rows.len()])),
            };
            rows.push(value.map_or(0, |n| self.visit(n, expected)));
        }
        (rows, labels)
    }

    /// `Function(x) x.Name`, `Sub() Go()`, or either with a block.
    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        self.block(|r| {
            let mut rows = Vec::new();
            let list = node.child_by_field_name("parameters");
            for (at, item) in list.map(children).into_iter().flatten().enumerate() {
                let ty = r.declared(item);
                let row = match (ty, expected) {
                    (0, 0) => 0,
                    (0, _) => r.b.add(json!(["LP", expected, at])),
                    _ => r.b.value(ty),
                };
                rows.push(row);
                r.b.env.push((r.name_of(item), row));
            }
            let mut words = r.low[node.byte_range()].split(|c: char| !c.is_alphanumeric());
            let head: Vec<_> = words.by_ref().take(3).collect();
            let asynchronous = head.contains(&"async");
            let sub = head.iter().find(|w| matches!(**w, "sub" | "function")) == Some(&"sub");
            let declared = r.declared(node);
            let mut result = match (declared, expected) {
                (0, 0) => 0,
                (0, _) => r.b.add(json!(["R", expected])),
                _ => r.b.value(declared),
            };
            if asynchronous && result != 0 {
                result = r.b.add(json!(["W", result]));
            }
            r.returns.push((result, vec![]));
            let body = node.child_by_field_name("body");
            let mut value = 0;
            for part in children(node) {
                if !matches!(
                    part.kind(),
                    "lambda_parameter_list" | "as_clause" | "lambda_modifier"
                ) {
                    let own = r.visit(part, if sub { 0 } else { result });
                    if Some(part) == body {
                        value = own;
                    }
                }
            }
            let returned = r.returns.pop().map_or(vec![], |r| r.1);
            let form = if sub { "void" } else { "value or void" };
            if sub {
                value = 0;
            } else if declared != 0 {
                value = r.b.value(declared);
            } else if !returned.is_empty() {
                value = r.known(returned);
            }
            if asynchronous && declared == 0 {
                value = r.standard("Task", &[value]);
            }
            r.b.add(json!(["L", rows, value, form, asynchronous]))
        })
    }

    /// `New N.M.Foo` without parentheses reads like a member of `New N`. The type as a
    /// row, and the name in the site of the extractor.
    fn created(&mut self, node: Node<'_>) -> Option<(usize, &'s str)> {
        let mut names = Vec::new();
        let mut at = node;
        while at.kind() == "member_access_expression" {
            names.push(at.child_by_field_name("member")?);
            at = at.child_by_field_name("object")?;
        }
        if at.kind() != "object_creation_expression" || children(at).len() != 1 {
            return None;
        }
        let first = at.child_by_field_name("type")?;
        if !matches!(first.kind(), "simple_name" | "global_qualified_name") {
            return None;
        }
        let mut path = Vec::new();
        self.path(first, &mut path);
        let mut place = first;
        for name in names.into_iter().rev() {
            // The types and namespaces in front.
            let row = self.b.add(json!(["T", self.b.def, path.join("."), []]));
            let spelling = self.spelling(self.last(place));
            self.b.site(place, "name", spelling)(&mut self.b, row);
            path.push(self.name(name));
            place = name;
        }
        let row = self.b.add(json!(["T", self.b.def, path.join("."), []]));
        Some((row, self.spelling(self.last(first))))
    }

    fn call(&mut self, node: Node<'_>, function: Node<'_>, args: Vec<Node<'_>>) -> usize {
        if function.kind() == "identifier" && self.name(function) == "nameof" {
            for part in args {
                self.reference(part, true, false);
            }
            return self.instance("String");
        }
        let given = node.child_by_field_name("type_arguments");
        let arity = given.map(|n| children(n).len());
        let row = self.b.reserve();
        let own = self.created(function);
        let (callee, site) = if let Some((made, name)) = own {
            (made, Some(self.b.site(node, "call", name)))
        } else {
            match function.kind() {
                "member_access_expression" | "with_member_access_expression" => {
                    let member = function.child_by_field_name("member");
                    let member = member.or_else(|| child(function, "identifier"));
                    let name = member.map_or("", |n| self.spelling(n));
                    let site = self.b.site(node, "call", name);
                    let owner = self.owner(function);
                    match member.map_or("", |n| self.name(n)) {
                        "new" => (self.wrap("#", owner), Some(site)),
                        name => (self.member_of(owner, name, arity), Some(site)),
                    }
                }
                "identifier" => {
                    let site = self.b.site(node, "call", self.spelling(function));
                    let name = self.name(function);
                    // In a function, its name without parentheses is the result.
                    match self.b.local(name).filter(|_| name != self.own) {
                        Some(row) => (row, None),
                        None if name.is_empty() => (0, None),
                        None => (
                            self.b.add(json!(["N", self.b.def, name, arity])),
                            Some(site),
                        ),
                    }
                }
                _ => (self.visit(function, 0), None),
            }
        };
        let given = given.map_or(vec![], |list| self.type_arguments(list));
        let (rows, labels) = self.arguments(args, row);
        self.b.rows[row] = json!(["C", callee, rows, labels, given]);
        if let Some(site) = site {
            site(&mut self.b, row);
        }
        row
    }

    /// Receiver of a member access.
    fn owner(&mut self, node: Node<'_>) -> usize {
        let Some(object) = node.child_by_field_name("object") else {
            return self.withs.last().copied().unwrap_or_default();
        };
        let row = self.visit(object, 0);
        let end = node
            .child_by_field_name("member")
            .map_or(object.end_byte(), |m| m.start_byte());
        match self.low[object.end_byte()..end].contains('?') {
            true => self.wrap("!", row),
            false => row,
        }
    }

    /// A function that is called without parentheses, or any other value.
    fn read(&mut self, row: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!(["V", row, [], [], []])),
        }
    }

    /// A name or member. `plain` gives the function itself instead of its result, and
    /// `statement` is a call without parentheses.
    fn reference(&mut self, node: Node<'_>, plain: bool, statement: bool) -> usize {
        if let Some((made, name)) = self.created(node) {
            let row = self.b.add(json!(["C", made, [], [], []]));
            self.b.site(node, "call", name)(&mut self.b, row);
            return row;
        }
        let (name, raw, at) = if node.kind() == "identifier" {
            let name = self.name(node);
            if name.is_empty() {
                return 0;
            }
            let member = node
                .parent()
                .filter(|p| p.kind() == "member_access_expression")
                .and_then(|p| p.child_by_field_name("member"))
                .filter(|m| *m != node)
                .map(|m| self.name(m));
            if let Some(row) = self
                .b
                .local(name)
                .filter(|_| !(plain || statement) || name != self.own)
            {
                // The variable can have the name of its type, in any letter case.
                return match member {
                    Some(member) if row != 0 => {
                        let own = self.b.add(json!(["NM", row, member, name]));
                        self.b.site(node, "name", self.spelling(node))(&mut self.b, own);
                        own
                    }
                    _ => row,
                };
            }
            let row = self.b.add(json!(["N", self.b.def, name, null]));
            let own = match member {
                Some(member) => self.b.add(json!(["NM", row, member])),
                None => row,
            };
            (node, own, own)
        } else {
            let member = node.child_by_field_name("member");
            let Some(member) = member.or_else(|| child(node, "identifier")) else {
                return self.all(node);
            };
            let owner = self.owner(node);
            let row = match self.name(member) {
                "new" => self.wrap("#", owner),
                name => self.member_of(owner, name, None),
            };
            (member, row, row)
        };
        let spelling = self.spelling(name);
        if plain {
            self.b.site(name, "name", spelling)(&mut self.b, raw);
            return raw;
        }
        let own = self.read(at);
        match statement {
            true => self.b.site(node, "call", spelling)(&mut self.b, own),
            false => self.b.site(name, "name", spelling)(&mut self.b, own),
        }
        self.read(raw)
    }

    /// `AddressOf F`.
    fn address(&mut self, node: Node<'_>, expected: usize) -> usize {
        let row = self.reference(node, true, false);
        let member = node.child_by_field_name("member");
        let member = member.or_else(|| child(node, "identifier")).unwrap_or(node);
        if row != 0 && self.b.rows[row][0] != "v" {
            let own = self.b.add(json!(["A", row, expected]));
            let place = self.b.position(member);
            // Instead of the site of the name alone, which can mean several functions.
            if let Some(rows) = self.b.sites.get_mut(&(place.0, place.1, "name")) {
                rows.pop();
            }
            self.b.site(member, "name", self.spelling(member))(&mut self.b, own);
            return own;
        }
        0
    }

    /// Statement that calls what it names.
    fn statement(&mut self, node: Node<'_>) {
        match node.kind() {
            "identifier" | "member_access_expression" | "with_member_access_expression" => {
                self.reference(node, false, true);
            }
            _ => {
                self.visit(node, 0);
            }
        }
    }

    fn initialize(&mut self, node: Node<'_>, owner: usize) {
        for item in children(node) {
            if item.kind() == "member_initializer" {
                let name = item
                    .child_by_field_name("name")
                    .map_or("", |n| self.name(n));
                let field = self.member_of(owner, name, None);
                self.part(item, "value", field);
                continue;
            }
            // Element, or arguments of `Add`.
            let call = self.b.reserve();
            let items = match item.kind() {
                "array_literal" | "collection_initializer" => children(item),
                _ => vec![item],
            };
            let mut rows = Vec::new();
            for item in items {
                let expected = self.b.add(json!(["X", call, rows.len()]));
                rows.push(self.visit(item, expected));
            }
            let labels = vec![Value::Null; rows.len()];
            let add = self.member_of(owner, "add", None);
            self.b.rows[call] = json!(["C", add, rows, labels, []]);
        }
    }

    fn create(&mut self, node: Node<'_>) -> usize {
        let ty = node.child_by_field_name("type");
        let array = child(node, "array_initializer");
        let kind = ty.map_or("", |n| n.kind());
        if array.is_some()
            || kind == "predefined_type"
            || kind == "array_type" && node.kind() == "array_creation_expression"
        {
            let mut item = ty.map_or(0, |n| self.ty(n));
            if kind != "array_type" || !fields(node, "bounds").is_empty() {
                item = self.standard("Array", &[item]);
            }
            for bound in fields(node, "bounds") {
                self.visit(bound, 0);
            }
            let value = self.b.value(item);
            let element = self.wrap("E", value);
            for part in array.map(children).into_iter().flatten() {
                self.visit(part, element);
            }
            return value;
        }
        // `New Foo()` reads like an array in some places.
        let ty = match kind {
            "array_type" => ty.and_then(|n| n.child_by_field_name("element_type")),
            _ => ty,
        };
        let row = self.b.reserve();
        let name = ty.map_or("", |n| self.spelling(self.last(n)));
        let site = self.b.site(node, "call", name);
        let made = ty.map_or(0, |n| self.ty(n));
        let list = match child(node, "argument_list") {
            Some(list) => children(list),
            None => fields(node, "bounds"),
        };
        let (rows, labels) = self.arguments(list, row);
        self.b.rows[row] = json!(["C", made, rows, labels, []]);
        for part in children(node) {
            if matches!(part.kind(), "object_initializer" | "collection_initializer") {
                self.withs.push(row);
                self.initialize(part, row);
                self.withs.pop();
            }
        }
        site(&mut self.b, row);
        row
    }

    /// The operator of a binary expression.
    fn operator(&self, node: Node<'_>) -> &'s str {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return "";
        };
        self.low[left.end_byte()..right.start_byte()]
            .trim_matches(|c: char| c.is_whitespace() || c == '_')
    }

    /// Long chains nest on the left side.
    fn binary(&mut self, node: Node<'_>) -> usize {
        let mut chain = vec![node];
        while let Some(left) = chain[chain.len() - 1].child_by_field_name("left") {
            if left.kind() != "binary_expression" {
                break;
            }
            chain.push(left);
        }
        let mut row = chain.last().map_or(0, |n| self.part(*n, "left", 0));
        for node in chain.into_iter().rev() {
            let right = self.part(node, "right", 0);
            row = match self.operator(node) {
                "&" => self.instance("String"),
                "/" | "^" => self.instance("Double"),
                "<<" | ">>" => row,
                "and" | "or" | "xor" => self.known(vec![row, right]),
                operator @ ("+" | "-" | "*" | "\\" | "mod") => {
                    self.b.add(json!(["B", operator, row, right]))
                }
                _ => self.instance("Boolean"),
            };
        }
        row
    }

    fn cast(&mut self, node: Node<'_>) -> usize {
        self.part(node, "expression", 0);
        if let Some(ty) = node.child_by_field_name("type") {
            let ty = self.ty(ty);
            return self.b.value(ty);
        }
        let text = &self.low[node.byte_range()];
        let name = match text.split('(').next().unwrap_or_default().trim() {
            "cint" => "Int32",
            "cuint" => "UInt32",
            "clng" => "Int64",
            "culng" => "UInt64",
            "cshort" => "Int16",
            "cushort" => "UInt16",
            "cbyte" => "Byte",
            "csbyte" => "SByte",
            "cstr" => "String",
            "cbool" => "Boolean",
            "cchar" => "Char",
            "cdbl" => "Double",
            "csng" => "Single",
            "cdec" => "Decimal",
            "cdate" => "DateTime",
            _ => "Object",
        };
        self.instance(name)
    }

    /// Range variables and clauses in order. Later clauses see the earlier variables.
    fn query(&mut self, node: Node<'_>) -> usize {
        self.block(|r| {
            let mut value = 0;
            r.clauses(node, &mut value);
            match value {
                0 => 0,
                _ => {
                    let ty = r.standard("IEnumerable", &[value]);
                    r.b.value(ty)
                }
            }
        })
    }

    fn clauses(&mut self, node: Node<'_>, value: &mut usize) {
        for part in children(node) {
            match part.kind() {
                "collection_range_variable" => {
                    let ty = self.declared(part);
                    let own = self.part(part, "collection", 0);
                    let row = match ty {
                        0 => self.wrap("E", own),
                        _ => self.b.value(ty),
                    };
                    *value = row;
                    if let Some(name) = part.child_by_field_name("variable") {
                        self.b.env.push((self.name(name), row));
                    }
                }
                "expression_range_variable" => {
                    let row = self.part(part, "expression", 0);
                    if let Some(name) = part.child_by_field_name("variable") {
                        self.b.env.push((self.name(name), row));
                    }
                    *value = 0;
                }
                "select_clause" => {
                    let items = children(part);
                    let mut rows = Vec::new();
                    for item in &items {
                        let own = item.child_by_field_name("expression");
                        let own = own.or_else(|| children(*item).pop());
                        rows.push(own.map_or(0, |n| self.visit(n, 0)));
                    }
                    *value = if let [only] = rows[..] { only } else { 0 };
                    for (item, row) in items.iter().zip(rows) {
                        if let Some(name) = item.child_by_field_name("name") {
                            self.b.env.push((self.name(name), row));
                        }
                    }
                }
                "group_by_clause" | "aggregate_clause" | "aggregate_element" => {
                    self.clauses(part, value);
                    *value = 0;
                }
                "into_element" => {
                    // Names here are new variables.
                    for name in children(part) {
                        if name.kind() == "identifier" {
                            self.b.env.push((self.name(name), 0));
                        }
                    }
                }
                kind if kind.ends_with("_clause") || kind == "join_condition" => {
                    let outer = *value;
                    self.clauses(part, value);
                    if kind != "from_clause"
                        && kind != "select_or_group_clause"
                        && kind != "query_body_clause"
                        && kind != "let_clause"
                    {
                        *value = outer;
                    }
                }
                "ERROR" => self.clauses(part, &mut 0),
                _ => {
                    self.visit(part, 0);
                }
            }
        }
    }

    /// The variable of a loop, which can be one that exists.
    fn counter(&mut self, node: Node<'_>, row: usize) {
        let Some(name) = node.child_by_field_name("variable") else {
            return;
        };
        if name.kind() != "identifier" {
            self.visit(name, 0);
            return;
        }
        let text = self.name(name);
        if child(node, "as_clause").is_some() || self.b.local(text).is_none_or(|r| r == 0) {
            self.b.env.push((text, row));
        }
    }

    fn visit(&mut self, node: Node<'_>, expected: usize) -> usize {
        if is_block(node.kind()) {
            return self.block(|r| r.compute(node, expected));
        }
        self.compute(node, expected)
    }

    fn compute(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "identifier" | "member_access_expression" | "with_member_access_expression" => {
                self.reference(node, false, false)
            }
            "invocation_expression" | "generic_invocation_expression" => {
                let list = node.child_by_field_name("arguments").map(children);
                match node.child_by_field_name("function") {
                    Some(function) => self.call(node, function, list.unwrap_or_default()),
                    None => self.all(node),
                }
            }
            "array_access_expression" => {
                let list = fields(node, "indices");
                let list = list.into_iter().filter(|n| n.is_named()).collect();
                match node.child_by_field_name("array") {
                    Some(function) => self.call(node, function, list),
                    None => self.all(node),
                }
            }
            "me_expression" | "myclass_expression" => {
                self.class.map_or(0, |c| self.b.add(json!(["this", c])))
            }
            "mybase_expression" => self.class.map_or(0, |c| self.b.add(json!(["base", c]))),
            "attribute" => {
                self.attribute(node);
                0
            }
            "simple_name"
            | "qualified_name"
            | "generic_name"
            | "global_qualified_name"
            | "predefined_type"
            | "array_type"
            | "nullable_type"
            | "tuple_type" => self.ty(node),
            "object_creation_expression" | "array_creation_expression" => self.create(node),
            "anonymous_object_creation_expression" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                for item in children(node) {
                    let own = children(item);
                    let name = item.child_by_field_name("name");
                    // `.A = 1` reads like a comparison, `x.A` takes the name of the member.
                    let part = own.last().copied().unwrap_or(item);
                    let (name, value) = match part.kind() {
                        "binary_expression" if name.is_none() => (
                            part.child_by_field_name("left")
                                .and_then(|l| child(l, "identifier")),
                            part.child_by_field_name("right"),
                        ),
                        _ => (
                            name.or(part.child_by_field_name("member")).or(Some(part)),
                            Some(part),
                        ),
                    };
                    rows.push(value.map_or(0, |n| self.visit(n, 0)));
                    names.push(name.map_or("", |n| self.name(n)));
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "tuple_expression" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                let mut name = None;
                for (at, part) in children(node).into_iter().enumerate() {
                    if node.field_name_for_named_child(at as u32) == Some("name") {
                        name = Some(self.name(part));
                    } else {
                        rows.push(self.visit(part, 0));
                        names.push(name.take().unwrap_or(""));
                    }
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "array_literal" => {
                let item = self.wrap("E", expected);
                let rows = children(node)
                    .into_iter()
                    .map(|n| self.visit(n, item))
                    .collect();
                // As an argument, it takes the type of the parameter.
                let item = match expected {
                    0 => self.known(rows),
                    _ => 0,
                };
                let ty = self.standard("Array", &[item]);
                self.b.value(ty)
            }
            "lambda_expression" => self.lambda(node, expected),
            "query_expression" => self.query(node),
            "await_expression" => {
                let part = children(node).pop();
                let row = part.map_or(0, |n| self.visit(n, 0));
                self.wrap("W", row)
            }
            "parenthesized_expression" => {
                let part = children(node).pop();
                part.map_or(0, |n| self.visit(n, expected))
            }
            "unary_expression" => {
                let Some(part) = children(node).pop() else {
                    return 0;
                };
                let operator = self.low[node.start_byte()..part.start_byte()].trim();
                match operator {
                    "addressof" => match part.kind() {
                        "identifier"
                        | "member_access_expression"
                        | "with_member_access_expression" => self.address(part, expected),
                        _ => self.visit(part, 0),
                    },
                    _ => self.visit(part, 0),
                }
            }
            "binary_expression" => self.binary(node),
            "cast_expression" => self.cast(node),
            "typeof_expression" => {
                if let Some(ty) = node.child_by_field_name("type") {
                    self.ty(ty);
                }
                self.instance("Type")
            }
            "typeof_is_expression" => {
                self.part(node, "expression", 0);
                if let Some(ty) = node.child_by_field_name("type") {
                    self.ty(ty);
                }
                self.instance("Boolean")
            }
            "if_expression" => {
                let list = children(node);
                let rows: Vec<_> = list.iter().map(|n| self.visit(*n, expected)).collect();
                let first = rows.first().copied().unwrap_or_default();
                let first = self.wrap("!", first);
                self.known(vec![first, rows.get(1).copied().unwrap_or_default()])
            }
            "conditional_expression" => {
                self.part(node, "condition", 0);
                let yes = self.part(node, "true_expression", expected);
                let no = self.part(node, "false_expression", expected);
                self.known(vec![yes, no])
            }
            "integer_literal" | "floating_point_literal" => {
                let text = &self.low[node.byte_range()];
                let hex = text.starts_with("&h");
                let name = match text.chars().last() {
                    _ if text.ends_with("ul") => "UInt64",
                    _ if text.ends_with("ui") => "UInt32",
                    _ if text.ends_with("us") => "UInt16",
                    Some('l' | '&') => "Int64",
                    Some('s') => "Int16",
                    Some('i' | '%') => "Int32",
                    Some('f') if !hex => "Single",
                    Some('!') => "Single",
                    Some('d') if !hex => "Decimal",
                    Some('@') => "Decimal",
                    _ if node.kind() == "floating_point_literal" => "Double",
                    _ => "Int32",
                };
                self.instance(name)
            }
            "string_literal" => self.instance("String"),
            "interpolated_string_literal" => {
                self.all(node);
                self.instance("String")
            }
            "character_literal" => self.instance("Char"),
            "boolean_literal" => self.instance("Boolean"),
            "date_literal" => self.instance("DateTime"),
            "nothing_literal" => self.b.add(json!(["null"])),
            "declaration_statement" => {
                let list = children(node);
                let items: Vec<_> = list
                    .into_iter()
                    .filter(|n| n.kind() == "variable_declarator")
                    .collect();
                self.variables(&items, |r, item, row| {
                    r.b.env.push((r.name_of(item), row));
                });
                0
            }
            "variable_declarator" => {
                self.variables(&[node], |r, item, row| {
                    r.b.env.push((r.name_of(item), row));
                });
                0
            }
            "expression_statement" | "call_statement" => {
                for part in children(node) {
                    self.statement(part);
                }
                0
            }
            "assignment_statement" => {
                let left = self.part(node, "left", 0);
                for part in children(node) {
                    if part.kind() == "ERROR" {
                        self.all(part);
                    }
                }
                self.part(node, "right", left);
                0
            }
            "return_statement" => {
                let expected = self.returns.last().map_or(0, |r| r.0);
                for part in children(node) {
                    let row = self.visit(part, expected);
                    if let Some(last) = self.returns.last_mut() {
                        last.1.push(row);
                    }
                }
                0
            }
            "for_statement" => {
                let ty = self.declared(node);
                let first = self.part(node, "from", 0);
                self.part(node, "to", 0);
                self.part(node, "step", 0);
                let row = match ty {
                    0 => first,
                    _ => self.b.value(ty),
                };
                self.counter(node, row);
                self.statements(node);
                0
            }
            "for_each_statement" => {
                let ty = self.declared(node);
                let list = self.part(node, "collection", 0);
                let row = match ty {
                    0 => self.wrap("E", list),
                    _ => self.b.value(ty),
                };
                self.counter(node, row);
                self.statements(node);
                0
            }
            "with_statement" => {
                let row = self.part(node, "expression", 0);
                self.withs.push(row);
                self.statements(node);
                self.withs.pop();
                0
            }
            "using_statement" => {
                for part in fields(node, "resource") {
                    self.visit(part, 0);
                }
                self.statements(node);
                0
            }
            "catch_block" => {
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                if let Some(name) = node.child_by_field_name("exception") {
                    let row = match ty {
                        0 => self.instance("Exception"),
                        _ => self.b.value(ty),
                    };
                    if ty != 0 || self.b.local(self.name(name)).is_none() {
                        self.b.env.push((self.name(name), row));
                    }
                }
                self.part(node, "filter", 0);
                self.statements(node);
                0
            }
            "if_statement" => {
                self.part(node, "condition", 0);
                for name in ["then_branch", "then_statement", "else_statement"] {
                    self.block(|r| {
                        for part in fields(node, name) {
                            r.visit(part, 0);
                        }
                    });
                }
                for part in children(node) {
                    if matches!(part.kind(), "elseif_clause" | "else_clause" | "ERROR") {
                        self.visit(part, 0);
                    }
                }
                0
            }
            "add_handler_statement" | "remove_handler_statement" => {
                let event = self.part(node, "event", 0);
                self.part(node, "handler", event);
                0
            }
            "raiseevent_statement" => {
                self.part(node, "event", 0);
                if let Some(list) = node.child_by_field_name("arguments") {
                    self.arguments(children(list), 0);
                }
                0
            }
            "constructor_initializer" => {
                if let Some(class) = self.class {
                    let own = self.low[node.byte_range()]
                        .trim_start()
                        .starts_with("mybase");
                    let own = if own { "base" } else { "this" };
                    let row = self.b.add(json!([own, class]));
                    let row = self.wrap("#", row);
                    self.b.site(node, "name", "New")(&mut self.b, row);
                }
                for list in children(node) {
                    if list.kind() == "argument_list" {
                        self.arguments(children(list), 0);
                    }
                }
                0
            }
            "named_argument" => self.part(node, "value", 0),
            "labeled_statement" => {
                for part in children(node).into_iter().skip(1) {
                    self.visit(part, 0);
                }
                0
            }
            "goto_statement"
            | "exit_statement"
            | "continue_statement"
            | "on_error_statement"
            | "resume_statement"
            | "preprocessor_directive"
            | "local_declaration_modifier"
            | "member_modifier" => 0,
            _ => self.all(node),
        }
    }

    /// The `body` parts of a statement.
    fn statements(&mut self, node: Node<'_>) {
        for part in fields(node, "body") {
            self.visit(part, 0);
        }
        for part in children(node) {
            if part.kind() == "ERROR" {
                self.all(part);
            }
        }
    }
}
