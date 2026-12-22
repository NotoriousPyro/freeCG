// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations and typed expressions of a Dart file, see `nominal::build`.
//!
//! The grammar has no nodes for call chains and declared types. Their parts are
//! siblings, so this reader works on lists of nodes.

use super::super::csharp::nominal::build::{
    child, children, fields, has, parse, Builder, NAMED, OPTIONAL,
};
use crate::value::{json, Value};
use tree_sitter::Node;

pub(super) fn annotate(file: &mut Value, src: &str) {
    // Names are read from the original.
    let Some(tree) = parse("dart", &super::mend(src)) else {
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
}

struct Reader<'s> {
    b: Builder<'s>,
    /// Innermost type declaration.
    class: Option<usize>,
    /// Expected type and results of the functions around the current node.
    returns: Vec<(usize, Vec<usize>)>,
    /// Directives as [kind, URI or library name, prefix, shown, hidden].
    uses: Vec<Value>,
}

/// All children, also the unnamed ones, without comments.
fn every<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut walk = node.walk();
    let all = node.children(&mut walk);
    all.filter(|n| !n.kind().ends_with("comment")).collect()
}

/// A node that continues the expression in front of it.
fn continues(node: &Node<'_>) -> bool {
    matches!(
        node.kind(),
        "selector"
            | "cascade_section"
            | "unconditional_assignable_selector"
            | "conditional_assignable_selector"
    )
}

/// Whether a statement leaves the block around it.
fn leaves(node: Node<'_>) -> bool {
    match node.kind() {
        "block" => children(node).pop().is_some_and(leaves),
        "expression_statement" => children(node)
            .first()
            .is_some_and(|n| matches!(n.kind(), "throw_expression" | "rethrow_expression")),
        kind => matches!(
            kind,
            "return_statement" | "break_statement" | "continue_statement"
        ),
    }
}

/// Names that a condition gives a narrower type, if it is true and if it is false.
type Narrowed<'s> = (Vec<(&'s str, usize)>, Vec<(&'s str, usize)>);

impl<'s> Reader<'s> {
    fn standard(&mut self, name: &str, args: &[usize]) -> usize {
        self.b.add(json!(["S", name, args]))
    }

    fn instance(&mut self, name: &str, args: &[usize]) -> usize {
        let ty = self.standard(name, args);
        self.b.value(ty)
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        match row {
            0 => 0,
            _ => self.b.add(json!([operation, row])),
        }
    }

    fn known(&mut self, rows: Vec<usize>) -> usize {
        let rows: Vec<_> = rows.into_iter().filter(|r| *r != 0).collect();
        match rows[..] {
            [] => 0,
            [only] => only,
            _ => self.b.add(json!(["U", rows])),
        }
    }

    /// The first value, or the second one while the type of the first is not known.
    fn either(&mut self, first: usize, second: usize) -> usize {
        match (first, second) {
            (0, row) | (row, 0) => row,
            _ => self.b.add(json!(["O", first, second])),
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

    fn declare(&mut self, name: Node<'_>, row: usize) {
        let text = self.b.text(name);
        if text != "_" {
            self.b.env.push((text, row));
        }
    }

    // Types

    /// The type that starts at a position of a list, which moves behind it.
    fn ty(&mut self, nodes: &[Node<'_>], at: &mut usize) -> usize {
        let mut row = 0;
        let Some(first) = nodes.get(*at) else {
            return 0;
        };
        *at += 1;
        match first.kind() {
            "type_identifier" => {
                let mut path = vec![*first];
                while nodes.get(*at).is_some_and(|n| n.kind() == ".")
                    && nodes
                        .get(*at + 1)
                        .is_some_and(|n| n.kind() == "type_identifier")
                {
                    path.push(nodes[*at + 1]);
                    *at += 2;
                }
                let mut args = Vec::new();
                if let Some(list) = nodes.get(*at).filter(|n| n.kind() == "type_arguments") {
                    args = self.types(*list);
                    *at += 1;
                }
                let names: Vec<_> = path.iter().map(|n| self.b.text(*n)).collect();
                if names[..] != ["dynamic"] {
                    row = self.b.add(json!(["T", self.b.def, names.join("."), args]));
                }
                let last = path[path.len() - 1];
                self.b.site(last, "name", names[names.len() - 1])(&mut self.b, row);
            }
            "void_type" => row = self.standard("void", &[]),
            "record_type" => {
                let (mut types, mut names) = (Vec::new(), Vec::new());
                for field in children(*first) {
                    let field = child(field, "typed_identifier").unwrap_or(field);
                    types.push(self.ty(&every(field), &mut 0));
                    names.push(child(field, "identifier").map_or("", |n| self.b.text(n)));
                }
                row = self.b.add(json!(["(", types, names]));
            }
            "function_type" => {
                let parts = every(*first);
                let mut inner = 0;
                let result = match parts.first().is_some_and(|n| n.kind() != "Function") {
                    true => self.ty(&parts, &mut inner),
                    false => 0,
                };
                let mut types = Vec::new();
                if let Some(list) = child(*first, "parameter_type_list") {
                    self.parameter_types(list, &mut types);
                }
                row = self.b.add(json!(["K", types, result]));
            }
            _ => {}
        }
        if nodes.get(*at).is_some_and(|n| n.kind() == "nullable_type") {
            *at += 1;
        }
        row
    }

    fn parameter_types(&mut self, list: Node<'_>, types: &mut Vec<usize>) {
        for item in children(list) {
            match item.kind() {
                "normal_parameter_type" => {
                    let own = child(item, "typed_identifier").unwrap_or(item);
                    types.push(self.ty(&every(own), &mut 0));
                }
                "optional_parameter_types" => {
                    // They are not part of the shape of a lambda.
                    self.parameter_types(item, &mut Vec::new());
                }
                "named_parameter_types" | "optional_positional_parameter_types" => {
                    self.parameter_types(item, &mut Vec::new());
                }
                "typed_identifier" => {
                    self.ty(&every(item), &mut 0);
                }
                _ => {}
            }
        }
    }

    /// Types in a list such as type arguments or interfaces.
    fn types(&mut self, list: Node<'_>) -> Vec<usize> {
        let nodes = every(list);
        let (mut found, mut at) = (Vec::new(), 0);
        while at < nodes.len() {
            match nodes[at].kind() {
                "type_identifier" | "void_type" | "record_type" | "function_type" => {
                    found.push(self.ty(&nodes, &mut at));
                }
                _ => at += 1,
            }
        }
        found
    }

    // Declarations

    fn members(&mut self, node: Node<'_>) {
        let nodes = every(node);
        // Where the type of a variable list starts.
        let mut start = 0;
        for (at, &item) in nodes.iter().enumerate() {
            let body = nodes.get(at + 1).copied();
            let body = body.filter(|n| n.kind() == "function_body");
            match item.kind() {
                ";" | "{" | "}" | "function_body" => start = at + 1,
                "static_final_declaration_list" | "initialized_identifier_list" => {
                    self.variables(&nodes[start..at], item);
                }
                "declaration" | "ERROR" => {
                    self.members(item);
                    start = at + 1;
                }
                kind if kind.ends_with("_signature") => {
                    let parts = children(item);
                    let inner = parts.iter().filter(|_| kind == "method_signature");
                    let own = inner.copied().find(|n| n.kind().ends_with("_signature"));
                    let own = own.unwrap_or(item);
                    let fixed = has(item, "static")
                        || nodes[start..at].iter().any(|n| n.kind() == "static");
                    let setup = |n: &&Node<'_>| matches!(n.kind(), "initializers" | "redirection");
                    let rest = nodes[at + 1..].iter().take_while(setup);
                    let rest = parts.iter().filter(setup).chain(rest);
                    self.signature(own, item, fixed, body, &rest.copied().collect::<Vec<_>>());
                    start = at + 1;
                }
                _ => {
                    self.member(item);
                }
            }
        }
    }

    fn member(&mut self, node: Node<'_>) {
        let own = node
            .child_by_field_name("name")
            .or_else(|| child(node, "identifier"));
        let name = own.map_or("", |n| self.b.text(n));
        match node.kind() {
            "class_definition" => match child(node, "mixin_application_class") {
                Some(alias) => {
                    let own = child(alias, "identifier").map_or("", |n| self.b.text(n));
                    self.class(node, alias, own, "class");
                }
                None => self.class(node, node, name, "class"),
            },
            "mixin_declaration" => self.class(node, node, name, "class"),
            "enum_declaration" => self.class(node, node, name, "enum"),
            "extension_type_declaration" => self.class(node, node, name, "struct"),
            "extension_declaration" => {
                let on = fields(node, "class");
                let next = self.b.defs.len();
                let unnamed = name.is_empty();
                let name = match name {
                    // The graph names it after the extended type.
                    "" => on.first().map_or("", |n| self.b.text(*n)),
                    _ => name,
                };
                self.class(node, node, name, "ext");
                self.b.defs[next]["u"] = unnamed.into();
            }
            "type_alias" => {
                let nodes = every(node);
                let equals = nodes.iter().position(|n| n.kind() == "=");
                let list = child(node, "formal_parameter_list");
                let named = match list {
                    // `typedef int Compare(T a, T b)`
                    Some(_) => nodes.iter().rposition(|n| n.kind() == "type_identifier"),
                    None => nodes.iter().position(|n| n.kind() == "type_identifier"),
                };
                let Some(named) = named else {
                    return;
                };
                let def = self.b.define(self.b.text(nodes[named]), "alias", node);
                self.inside(def, |r| {
                    r.generics(def, node);
                    let target = match (equals, list) {
                        (Some(equals), _) => r.ty(&nodes, &mut (equals + 1)),
                        (None, Some(list)) => {
                            let result = r.ty(&nodes[..named], &mut 1);
                            let types: Vec<_> = r.parameters(list);
                            let types: Vec<_> = types.iter().map(|p| p[1].clone()).collect();
                            r.b.add(json!(["K", types, result]))
                        }
                        _ => 0,
                    };
                    r.b.defs[def]["t"] = target.into();
                });
            }
            "import_or_export" => self.directive(node),
            "part_directive" | "part_of_directive" => {
                let kind = if node.kind() == "part_directive" {
                    "part"
                } else {
                    "of"
                };
                let name = match child(node, "uri") {
                    Some(uri) => self.uri(uri),
                    None => child(node, "dotted_identifier_list")
                        .map_or("", |n| self.b.text(n))
                        .to_owned(),
                };
                self.uses.push(json!([kind, name, null, null, []]));
            }
            "library_name" => {
                let name = child(node, "dotted_identifier_list").map_or("", |n| self.b.text(n));
                self.uses.push(json!(["name", name, null, null, []]));
            }
            "enum_constant" => {
                let def = self.b.define(name, "field", node);
                self.b.defs[def]["s"] = true.into();
                if let Some(class) = self.class {
                    let value = self.b.add(json!(["this", class]));
                    self.b.defs[def]["t"] = value.into();
                    if let Some(list) =
                        child(node, "argument_part").and_then(|p| child(p, "arguments"))
                    {
                        let ty = self.b.add(json!(["#", value]));
                        self.make(list, ty);
                    }
                }
            }
            "annotation" => {
                self.annotation(node);
            }
            "representation_declaration" => {
                let nodes = every(node);
                let ty = nodes
                    .iter()
                    .position(|n| n.kind() == "type_identifier")
                    .map_or(0, |at| self.ty(&nodes, &mut { at }));
                let def = self.b.define(name, "field", node);
                self.b.defs[def]["t"] = self.b.value(ty).into();
                if let Some(class) = self.class {
                    let text = self.b.defs[class]["n"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let made = self.b.define(&text, "ctor", node);
                    self.b.defs[made]["a"] = json!([[name, ty, 0, null]]);
                }
            }
            "class_body" | "extension_body" | "enum_body" => self.members(node),
            // After a syntax error.
            "local_function_declaration" => {
                self.visit(node, 0);
                self.b.env.pop();
            }
            _ => {}
        }
    }

    fn uri(&self, node: Node<'_>) -> String {
        let text = child(node, "string_literal").map_or("", |n| self.b.text(n));
        text.trim_start_matches('r').replace(['\'', '"'], "")
    }

    fn directive(&mut self, node: Node<'_>) {
        let export = child(node, "library_export");
        let Some(own) = export.or_else(|| {
            child(node, "library_import").and_then(|n| child(n, "import_specification"))
        }) else {
            return;
        };
        let uri = child(own, "configurable_uri")
            .and_then(|n| child(n, "uri"))
            .or_else(|| child(own, "uri"));
        let uri = uri.map_or(String::new(), |n| self.uri(n));
        let prefix = child(own, "identifier").map(|n| self.b.text(n));
        let (mut show, mut hide) = (None, Vec::new());
        for part in children(own) {
            if part.kind() == "combinator" {
                let names: Vec<_> = children(part).into_iter().map(|n| self.b.text(n)).collect();
                match has(part, "show") {
                    true => show = Some(names),
                    false => hide.extend(names),
                }
            }
        }
        let kind = if export.is_some() { "export" } else { "import" };
        self.uses.push(json!([kind, uri, prefix, show, hide]));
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

    fn generics(&mut self, def: usize, node: Node<'_>) {
        let Some(list) = child(node, "type_parameters") else {
            return;
        };
        let mut own = Vec::new();
        for item in children(list) {
            if let Some(name) = child(item, "type_identifier") {
                own.push(json!([self.b.text(name), [], false]));
            }
        }
        self.b.defs[def]["g"] = json!(own);
        for (at, item) in children(list).into_iter().enumerate() {
            if let Some(bound) = child(item, "type_bound") {
                let bounds = self.types(bound);
                self.b.defs[def]["g"][at][1] = bounds.into();
            }
        }
    }

    /// `node` is the graph node and `part` has the clauses.
    fn class(&mut self, node: Node<'_>, part: Node<'_>, name: &str, kind: &str) {
        let def = self.b.define(name, kind, node);
        let env = std::mem::take(&mut self.b.env);
        let class = self.class.replace(def);
        self.inside(def, |r| {
            r.generics(def, part);
            // What comes first wins: mixins, the superclass, then interfaces.
            let (mut mixed, mut bases, mut last) = (Vec::new(), Vec::new(), Vec::new());
            let above = child(part, "superclass").or_else(|| child(part, "mixin_application"));
            if let Some(above) = above {
                bases = r.types(above);
                if let Some(list) = child(above, "mixins") {
                    mixed = r.types(list);
                }
            }
            if let Some(list) = child(part, "mixins") {
                mixed = r.types(list);
            }
            if let Some(list) = child(part, "interfaces") {
                last = r.types(list);
            }
            if kind == "ext" {
                let on = every(part);
                let at = on.iter().position(|n| n.kind() == "on").unwrap_or(on.len());
                r.b.defs[def]["e"] = r.ty(&on, &mut (at + 1)).into();
            } else if part.kind() == "mixin_declaration" {
                bases = r.types(part);
            }
            if kind == "enum" {
                bases.push(r.standard("Enum", &[]));
                let own = r.b.add(json!(["this", def]));
                let own = r.b.add(json!(["#", own]));
                let list = r.instance("List", &[own]);
                let all = r.b.define("values", "field", part);
                r.b.defs[all]["t"] = list.into();
                r.b.defs[all]["s"] = true.into();
            }
            mixed.reverse();
            mixed.extend(bases);
            mixed.retain(|b| *b != 0);
            // What a mixin applies to is only an interface of it.
            let chain = if part.kind() == "mixin_declaration" {
                0
            } else {
                mixed.len()
            };
            r.b.defs[def]["c"] = chain.into();
            mixed.extend(last.into_iter().filter(|b| *b != 0));
            r.b.defs[def]["b"] = mixed.into();
            r.members(part);
        });
        self.class = class;
        self.b.env = env;
    }

    fn variables(&mut self, before: &[Node<'_>], list: Node<'_>) {
        let start = before.iter().position(|n| {
            matches!(
                n.kind(),
                "type_identifier" | "void_type" | "record_type" | "function_type"
            )
        });
        let ty = start.map_or(0, |at| self.ty(before, &mut { at }));
        let value = self.b.value(ty);
        let fixed = before.iter().any(|n| n.kind() == "static");
        for item in children(list) {
            let parts = children(item);
            let Some(name) = parts.first().filter(|n| n.kind() == "identifier") else {
                continue;
            };
            let def = self.b.define(self.b.text(*name), "field", item);
            self.b.defs[def]["s"] = fixed.into();
            let own = self.inside(def, |r| r.list(&parts[1..], value));
            let row = if ty == 0 { own } else { value };
            self.b.defs[def]["t"] = row.into();
        }
    }

    fn signature(
        &mut self,
        node: Node<'_>,
        at: Node<'_>,
        fixed: bool,
        body: Option<Node<'_>>,
        rest: &[Node<'_>],
    ) {
        let nodes = every(node);
        let kind = node.kind();
        // `factory(..)`, `new(..)` and `new name(..)`
        let short = node
            .child_by_field_name("name")
            .filter(|_| kind == "function_signature" && self.class.is_some())
            .map(|n| (self.b.text(n), self.b.src[..n.start_byte()].trim_end()))
            .filter(|(name, before)| {
                matches!(*name, "factory" | "new")
                    || before
                        .strip_suffix("new")
                        .is_some_and(|b| b.ends_with([' ', '\n']))
            })
            .map(|(name, _)| name);
        if kind.contains("constructor_signature") || short.is_some() {
            let names: Vec<_> = nodes
                .iter()
                .take_while(|n| n.kind() != "formal_parameter_list")
                .filter(|n| n.kind() == "identifier")
                .map(|n| self.b.text(*n))
                .collect();
            let Some(class) = self.class else { return };
            let own = self.b.defs[class]["n"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let first = match (short, names.first()) {
                (Some(_), _) => own.as_str(),
                (_, Some(first)) => first,
                _ => return,
            };
            let name = short.or(names.get(1).copied());
            let name = name.filter(|n| !matches!(*n, "new" | "factory"));
            let def = match name {
                Some(name) => self.b.define(name, "method", at),
                None => self.b.define(first, "ctor", at),
            };
            if name.is_some() {
                self.b.defs[def]["s"] = true.into();
                self.b.defs[def]["r"] = self.b.add(json!(["this", class])).into();
            }
            self.inside(def, |r| {
                if let Some(list) = child(node, "formal_parameter_list") {
                    r.b.defs[def]["a"] = r.parameters(list).into();
                }
                if kind.starts_with("redirecting") {
                    let equals = nodes.iter().position(|n| n.kind() == "=");
                    r.ty(&nodes, &mut (equals.map_or(nodes.len(), |e| e + 1)));
                }
                for part in rest {
                    r.initializers(*part, class);
                }
                r.returns.push((0, vec![]));
                if let Some(body) = body {
                    r.body(body, 0);
                }
                r.returns.pop();
            });
            return;
        }
        let named = nodes.iter().position(|n| {
            Some(*n) == node.child_by_field_name("name")
                || matches!(n.kind(), "operator" | "get" | "set")
        });
        let (Some(named), Some(name)) = (
            named,
            node.child_by_field_name("name")
                .or_else(|| nodes.get(named? + 1).copied()),
        ) else {
            return;
        };
        let text = self.b.text(name);
        let text = match kind {
            "operator_signature" if text.starts_with('[') => text.to_owned(),
            "operator_signature" => format!("op{text}"),
            // Reads of the name mean the getter.
            "setter_signature" => format!("{text}="),
            _ => text.to_owned(),
        };
        let kind = match (kind, self.class) {
            ("getter_signature", _) => "field",
            (_, Some(_)) => "method",
            _ => "func",
        };
        let def = self.b.define(&text, kind, at);
        self.b.defs[def]["s"] = fixed.into();
        self.inside(def, |r| {
            r.generics(def, node);
            let result = match named {
                0 => 0,
                _ => r.ty(&nodes, &mut 0),
            };
            if let Some(list) = child(node, "formal_parameter_list") {
                r.b.defs[def]["a"] = r.parameters(list).into();
            }
            let value = r.b.value(result);
            if kind == "field" {
                r.b.defs[def]["t"] = value.into();
            } else {
                r.b.defs[def]["r"] = result.into();
            }
            if let Some(body) = body {
                r.returning(body, value);
            }
        });
    }

    /// Body of a function with this result.
    fn returning(&mut self, body: Node<'_>, value: usize) -> Vec<usize> {
        let expected = match has(body, "async") {
            true => self.wrap("W", value),
            false => value,
        };
        self.returns.push((expected, vec![]));
        let own = self.body(body, expected);
        let mut found = self.returns.pop().map_or(vec![], |r| r.1);
        found.push(own);
        found
    }

    fn body(&mut self, body: Node<'_>, expected: usize) -> usize {
        let parts = children(body);
        match parts.first() {
            Some(block) if block.kind() == "block" => {
                self.visit(*block, 0);
                0
            }
            _ => self.list(&parts, expected),
        }
    }

    fn initializers(&mut self, node: Node<'_>, class: usize) {
        for item in children(node) {
            let own = children(item);
            if item.kind() == "arguments" {
                self.arguments(item, 0);
            } else if has(item, "super") {
                if let Some(list) = child(item, "arguments") {
                    let base = self.b.add(json!(["base", class]));
                    let ty = self.b.add(json!(["#", base]));
                    self.make(list, ty);
                }
            } else {
                for part in own {
                    match part.kind() {
                        "field_initializer" => {
                            let parts = children(part);
                            let at = parts.iter().position(|n| n.kind() == "identifier");
                            let owner = self.b.add(json!(["this", class]));
                            let name = at.map_or("", |at| self.b.text(parts[at]));
                            let field = self.member_of(owner, name);
                            self.list(&parts[at.map_or(0, |at| at + 1)..], field);
                        }
                        "arguments" => {
                            self.arguments(part, 0);
                        }
                        _ => {
                            self.visit(part, 0);
                        }
                    }
                }
            }
        }
    }

    /// Parameters as facts. Their names become local.
    fn parameters(&mut self, list: Node<'_>) -> Vec<Value> {
        let mut found = Vec::new();
        self.parameter_list(list, 0, &mut found);
        found
    }

    fn parameter_list(&mut self, list: Node<'_>, mut flags: u64, found: &mut Vec<Value>) {
        let nodes = every(list);
        let mut at = 0;
        while at < nodes.len() {
            let item = nodes[at];
            at += 1;
            match item.kind() {
                "{" => flags = OPTIONAL | NAMED,
                "[" => flags = OPTIONAL,
                "optional_formal_parameters" => self.parameter_list(item, 0, found),
                "formal_parameter" => {
                    let (name, ty, row) = self.parameter(item);
                    found.push(json!([self.b.text(name), ty, flags, null]));
                    self.declare(name, row);
                    if nodes.get(at).is_some_and(|n| matches!(n.kind(), "=" | ":")) {
                        let rest = nodes[at + 1..].iter();
                        let value: Vec<_> = rest.take_while(|n| n.is_named()).copied().collect();
                        let value: Vec<_> = value
                            .into_iter()
                            .filter(|n| n.kind() != "formal_parameter")
                            .collect();
                        self.list(&value, row);
                    }
                }
                _ => {}
            }
        }
    }

    /// Name, declared type and value of a parameter.
    fn parameter<'t>(&mut self, item: Node<'t>) -> (Node<'t>, usize, usize) {
        let field =
            child(item, "constructor_param").or_else(|| child(item, "super_formal_parameter"));
        let own = field.unwrap_or(item);
        let nodes = every(own);
        let name = own
            .child_by_field_name("name")
            .or_else(|| child(own, "identifier"))
            .unwrap_or(own);
        let start = nodes.iter().position(|n| {
            matches!(
                n.kind(),
                "type_identifier" | "void_type" | "record_type" | "function_type"
            )
        });
        let mut ty = start.map_or(0, |at| self.ty(&nodes, &mut { at }));
        if let Some(list) = child(own, "formal_parameter_list") {
            // `void done(int code)`
            let types = self.block(|r| r.parameters(list));
            let types: Vec<_> = types.iter().map(|p| p[1].clone()).collect();
            ty = self.b.add(json!(["K", types, ty]));
        }
        if let (0, Some(field), Some(class)) = (ty, field, self.class) {
            let row = match field.kind() {
                "constructor_param" => "this",
                _ => "base",
            };
            let owner = self.b.add(json!([row, class]));
            if row == "this" {
                let value = self.member_of(owner, self.b.text(name));
                ty = self.b.add(json!(["#", value]));
            }
        }
        let row = self.b.value(ty);
        (name, ty, row)
    }

    fn annotation(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mut row = 0;
        let mut last = "";
        for part in self.b.text(name).split('.') {
            last = part.trim();
            row = match row {
                0 => self.b.add(json!(["N", self.b.def, last, null])),
                _ => self.member_of(row, last),
            };
        }
        let site = self.b.site(node, "name", last);
        if let Some(list) = child(node, "arguments") {
            self.make(list, row);
        }
        site(&mut self.b, row);
    }

    // Expressions

    /// Call with an argument list of its own.
    fn make(&mut self, list: Node<'_>, callee: usize) -> usize {
        let row = self.b.reserve();
        let (rows, labels) = self.arguments(list, row);
        self.b.rows[row] = json!(["C", callee, rows, labels, []]);
        row
    }

    /// Arguments of a call as rows and labels. Row `call` is reserved for it.
    fn arguments(&mut self, list: Node<'_>, call: usize) -> (Vec<usize>, Vec<Option<&'s str>>) {
        let (mut rows, mut labels) = (Vec::new(), Vec::new());
        for item in children(list) {
            if !matches!(item.kind(), "argument" | "named_argument") {
                continue;
            }
            let label = child(item, "label");
            let label = label.and_then(|n| child(n, "identifier"));
            labels.push(label.map(|n| self.b.text(n)));
            let expected = match call {
                0 => 0,
                _ => self.b.add(json!(["X", call, rows.len()])),
            };
            let parts: Vec<_> = children(item)
                .into_iter()
                .filter(|n| n.kind() != "label")
                .collect();
            rows.push(self.list(&parts, expected));
        }
        (rows, labels)
    }

    /// Visit the expressions in a list of siblings. The last one gives the value.
    fn list(&mut self, nodes: &[Node<'_>], expected: usize) -> usize {
        let mut row = 0;
        let mut at = 0;
        while at < nodes.len() {
            let more = nodes[at + 1..].iter().take_while(|n| continues(n)).count();
            row = self.chain(&nodes[at..=at + more], expected);
            at += more + 1;
        }
        row
    }

    /// Operands of an operation with the operators between them.
    fn operands(&mut self, node: Node<'_>) -> usize {
        let nodes = every(node);
        let (mut row, mut operator) = (0, "");
        let mut at = 0;
        let mut first = true;
        while at < nodes.len() {
            let kind = nodes[at].kind();
            if kind.ends_with("_operator") || !nodes[at].is_named() {
                operator = self.b.text(nodes[at]);
                at += 1;
                continue;
            }
            let more = nodes[at + 1..].iter().take_while(|n| continues(n)).count();
            let next = self.chain(&nodes[at..=at + more], 0);
            at += more + 1;
            row = match (std::mem::take(&mut first), row, next) {
                (true, ..) => next,
                (_, 0, 0) => 0,
                _ => self.b.add(json!(["B", operator, row, next])),
            };
        }
        row
    }

    /// An expression with the selectors behind it.
    fn chain(&mut self, nodes: &[Node<'_>], expected: usize) -> usize {
        let Some((&head, tails)) = nodes.split_first() else {
            return 0;
        };
        if tails.is_empty() && head.kind() != "identifier" {
            return self.visit(head, expected);
        }
        let mut name = "";
        let before = &self.b.src[..head.start_byte()];
        let row = match head.kind() {
            // `.name` of the expected type.
            "identifier" if before.ends_with('.') && !before.ends_with("..") => {
                name = self.b.text(head);
                let ty = self.wrap("#", expected);
                let row = match name {
                    "new" => ty,
                    _ => self.member_of(ty, name),
                };
                self.b.site(head, "name", name)(&mut self.b, row);
                row
            }
            "identifier" => {
                name = self.b.text(head);
                let arguments = tails.first().and_then(|t| child(*t, "type_arguments"));
                let row = match (self.b.local(name), arguments) {
                    (Some(row), _) => row,
                    // `List<int>.filled`
                    (None, Some(list)) => {
                        let args = self.types(list);
                        self.b.add(json!(["T", self.b.def, name, args]))
                    }
                    _ => self.b.add(json!(["N", self.b.def, name, null])),
                };
                // Of the local names only functions have nodes.
                match self.b.local(name).is_some() && self.b.rows[row][0] != "D" {
                    true => name = "",
                    false => self.b.site(head, "name", name)(&mut self.b, row),
                }
                row
            }
            _ => self.visit(head, 0),
        };
        self.tails(row, name, tails)
    }

    /// Selectors behind a value, which has a name if it can be called.
    fn tails(&mut self, mut row: usize, mut name: &'s str, tails: &[Node<'_>]) -> usize {
        for tail in tails {
            if tail.kind() == "cascade_section" {
                self.cascade(*tail, row);
                continue;
            }
            let part = match tail.kind() {
                "selector" => children(*tail).first().copied(),
                _ => Some(*tail),
            };
            let Some(part) = part else {
                continue; // `!`
            };
            match part.kind() {
                "argument_part" => row = self.call(*tail, part, row, name),
                "type_arguments" => {}
                _ => (row, name) = self.access(part, row),
            }
        }
        row
    }

    /// `.name` or `[index]` after a value.
    fn access(&mut self, part: Node<'_>, owner: usize) -> (usize, &'s str) {
        if let Some(name) = child(part, "identifier") {
            let text = self.b.text(name);
            let row = self.member_of(owner, text);
            self.b.site(name, "name", text)(&mut self.b, row);
            return (row, text);
        }
        if let Some(index) = child(part, "index_selector") {
            self.list(&children(index), 0);
            let row = self.wrap("I", owner);
            return (row, "");
        }
        (0, "")
    }

    /// The name that an assignment ends with means the setter, if there is one.
    fn written(&mut self, target: Option<Node<'_>>) {
        let mut name = target;
        while let Some(node) = name.filter(|n| n.kind() != "identifier") {
            if child(node, "index_selector").is_some() {
                return;
            }
            name = children(node).last().copied();
        }
        let Some(name) = name else { return };
        let (line, column) = self.b.position(name);
        let sites = self.b.sites.get(&(line, column, "name"));
        let Some(row) = sites.and_then(|s| s.last()).map(|s| s.1) else {
            return;
        };
        let mut setter = self.b.rows[row].clone();
        if setter[0] != "M" && setter[0] != "N" {
            return;
        }
        setter[2] = format!("{}=", self.b.text(name)).into();
        let setter = self.b.add(setter);
        let row = self.b.add(json!(["=", setter, row]));
        if let Some(site) = self.b.sites.get_mut(&(line, column, "name")) {
            if let Some(last) = site.last_mut() {
                last.1 = row;
            }
        }
    }

    fn call(&mut self, at: Node<'_>, part: Node<'_>, callee: usize, name: &'s str) -> usize {
        let row = self.b.reserve();
        let given = child(part, "type_arguments").map_or(vec![], |n| self.types(n));
        let site = (!name.is_empty()).then(|| self.b.site(at, "call", name));
        let list = child(part, "arguments");
        let (rows, labels) = list.map_or((vec![], vec![]), |l| self.arguments(l, row));
        self.b.rows[row] = json!(["C", callee, rows, labels, given]);
        if let Some(site) = site {
            site(&mut self.b, row);
        }
        row
    }

    /// Callee, type arguments and the rest of `A<int>(x)`, which the grammar reads as
    /// two comparisons in some places.
    #[allow(clippy::type_complexity)]
    fn generic_call<'t>(&self, node: Node<'t>) -> Option<(Vec<Node<'t>>, Node<'t>, Vec<Node<'t>>)> {
        let outer = children(node);
        let [first, close, ref rest @ ..] = outer[..] else {
            return None;
        };
        let inner = children(first);
        let open = inner
            .iter()
            .position(|n| n.kind() == "relational_operator")?;
        let fits = first.kind() == "relational_expression"
            && self.b.text(inner[open]) == "<"
            && inner.len() == open + 2
            && inner[open + 1].kind() == "identifier"
            && self.b.text(close) == ">"
            && matches!(
                rest.first()?.kind(),
                "parenthesized_expression" | "record_literal"
            );
        fits.then(|| (inner[..open].to_vec(), inner[open + 1], rest.to_vec()))
    }

    fn written_call(
        &mut self,
        node: Node<'_>,
        callee: &[Node<'_>],
        given: Node<'_>,
        rest: &[Node<'_>],
    ) -> usize {
        let given = self.b.add(json!(["T", self.b.def, self.b.text(given), []]));
        let row = self.b.reserve();
        let site = self.b.site(node, "call", "");
        let callee = self.list(callee, 0);
        let (mut rows, mut labels) = (Vec::new(), Vec::new());
        let parts = children(rest[0]);
        let mut next = 0;
        while next < parts.len() {
            let mut own = vec![parts[next]];
            let mut label = None;
            if own[0].kind() == "record_field" {
                own = children(own[0]);
            } else {
                // One argument has no node of its own.
                next = parts.len();
                own.clone_from(&parts);
            }
            next += 1;
            if let Some(first) = own.first().copied().filter(|n| n.kind() == "label") {
                label = child(first, "identifier").map(|n| self.b.text(n));
                own.remove(0);
            }
            let expected = self.b.add(json!(["X", row, rows.len()]));
            rows.push(self.list(&own, expected));
            labels.push(label);
        }
        self.b.rows[row] = json!(["C", callee, rows, labels, [given]]);
        site(&mut self.b, row);
        self.tails(row, "", &rest[1..])
    }

    fn cascade(&mut self, node: Node<'_>, owner: usize) {
        let nodes = every(node);
        let (mut row, mut name) = (owner, "");
        let mut at = 0;
        while at < nodes.len() {
            let part = nodes[at];
            at += 1;
            match part.kind() {
                "cascade_selector" => (row, name) = self.access(part, row),
                "selector" => {
                    if let Some(inner) = children(part).first() {
                        match inner.kind() {
                            "argument_part" => row = self.call(part, *inner, row, name),
                            _ => (row, name) = self.access(*inner, row),
                        }
                    }
                }
                "argument_part" => row = self.call(part, part, row, name),
                "unconditional_assignable_selector" | "conditional_assignable_selector" => {
                    (row, name) = self.access(part, row);
                }
                "=" => self.written(nodes[..at - 1].last().copied()),
                _ if part.is_named() => {
                    let rest: Vec<_> = nodes[at - 1..]
                        .iter()
                        .filter(|n| n.is_named())
                        .copied()
                        .collect();
                    self.list(&rest, row);
                    break;
                }
                _ => {}
            }
        }
    }

    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        self.block(|r| {
            let mut rows = Vec::new();
            if let Some(list) = node.child_by_field_name("parameters") {
                let depth = r.b.env.len();
                for (at, own) in r.parameters(list).iter().enumerate() {
                    let ty = own[1].as_u64().unwrap_or_default() as usize;
                    let row = match (ty, expected) {
                        (0, 0) => 0,
                        (0, _) => r.b.add(json!(["LP", expected, at])),
                        _ => r.b.value(ty),
                    };
                    rows.push(row);
                    if let Some(local) = r.b.env[depth..].iter_mut().find(|l| own[0] == l.0) {
                        local.1 = row;
                    }
                }
            }
            let Some(body) = node.child_by_field_name("body") else {
                return 0;
            };
            let result = match expected {
                0 => 0,
                _ => r.b.add(json!(["R", expected])),
            };
            let found = r.returning(body, result);
            let mut value = r.known(found);
            if has(body, "async") {
                value = r.standard("Future", &[value]);
            }
            r.b.add(json!(["L", rows, value, "value or void", false]))
        })
    }

    /// Types that a condition establishes.
    fn narrowed(&mut self, nodes: &[Node<'_>]) -> Narrowed<'s> {
        let [node] = nodes else {
            return (vec![], vec![]);
        };
        let node = *node;
        let parts = children(node);
        match node.kind() {
            "parenthesized_expression" => self.narrowed(&parts),
            "unary_expression"
                if has(node, "prefix_operator") && self.b.text(node).starts_with('!') =>
            {
                let (yes, no) = self.narrowed(&parts[1..]);
                (no, yes)
            }
            "logical_and_expression" => {
                let mut all = Vec::new();
                for part in parts {
                    all.extend(self.narrowed(&[part]).0);
                }
                (all, vec![])
            }
            "logical_or_expression" => {
                let mut all = Vec::new();
                for part in parts {
                    all.extend(self.narrowed(&[part]).1);
                }
                (vec![], all)
            }
            "type_test_expression" => {
                let [name, test] = parts[..] else {
                    return (vec![], vec![]);
                };
                if name.kind() != "identifier" || test.kind() != "type_test" {
                    return (vec![], vec![]);
                }
                let inner = every(test);
                let ty = self.ty(&inner, &mut 1);
                let value = self.b.value(ty);
                let own = vec![(self.b.text(name), value)];
                match self.b.text(inner[0]).contains('!') {
                    true => (vec![], own),
                    false => (own, vec![]),
                }
            }
            _ => (vec![], vec![]),
        }
    }

    // Patterns

    /// Declare the names of a pattern. Plain names are new in a declaration and
    /// constants in a `case`.
    fn pattern(&mut self, node: Node<'_>, subject: usize, new: bool) {
        let nodes = every(node);
        match node.kind() {
            "variable_pattern" => {
                let at = nodes.iter().position(|n| {
                    matches!(
                        n.kind(),
                        "type_identifier" | "void_type" | "record_type" | "function_type"
                    )
                });
                let ty = at.map_or(0, |at| self.ty(&nodes, &mut { at }));
                let value = if ty == 0 { subject } else { self.b.value(ty) };
                if let Some(name) = child(node, "identifier") {
                    self.declare(name, value);
                }
            }
            "constant_pattern" => match children(node)[..] {
                [name] if new && name.kind() == "identifier" => self.declare(name, subject),
                _ => {
                    self.list(&children(node), subject);
                }
            },
            "object_pattern" => {
                let mut at = 0;
                let ty = self.ty(&nodes, &mut at);
                let own = self.b.value(ty);
                self.entries(&nodes[at..], new, |r, label, _| r.member_of(own, label));
            }
            "record_pattern" => self.entries(&nodes, new, |r, label, at| match label {
                "" => r.component(subject, at),
                _ => r.member_of(subject, label),
            }),
            "list_pattern" => {
                let item = self.wrap("E", subject);
                for part in children(node) {
                    self.pattern(part, item, new);
                }
            }
            "rest_pattern" => {
                for part in children(node) {
                    self.pattern(part, subject, new);
                }
            }
            "map_pattern" => {
                let value = self.wrap("I", subject);
                for part in children(node) {
                    if part.kind().ends_with("_pattern") {
                        self.pattern(part, value, new);
                    } else {
                        self.visit(part, 0);
                    }
                }
            }
            _ => {
                for part in children(node) {
                    match part.kind().ends_with("_pattern") {
                        true => self.pattern(part, subject, new),
                        false => {
                            self.visit(part, 0);
                        }
                    }
                }
            }
        }
    }

    /// Parts of an object or record pattern: `name: pattern`, `:pattern` or `pattern`.
    fn entries(
        &mut self,
        nodes: &[Node<'_>],
        new: bool,
        value: impl Fn(&mut Self, &str, usize) -> usize,
    ) {
        let mut label = None;
        let mut colon = false;
        let mut count = 0;
        for node in nodes {
            match node.kind() {
                "identifier" => label = Some(self.b.text(*node)),
                ":" => colon = true,
                kind if kind.ends_with("_pattern") => {
                    let named = children(*node)
                        .into_iter()
                        .rfind(|n| n.kind() == "identifier");
                    let own = match (label.take(), std::mem::take(&mut colon)) {
                        (Some(label), true) => label,
                        // `:name`
                        (None, true) => named.map_or("", |n| self.b.text(n)),
                        _ => {
                            count += 1;
                            ""
                        }
                    };
                    let row = value(self, own, count.max(1) - 1);
                    self.pattern(*node, row, new);
                }
                _ => {}
            }
        }
    }

    /// Condition of an `if`, which may be a pattern. Its names stay declared, and those
    /// that hold when it is false are the result.
    fn condition(&mut self, nodes: &[Node<'_>]) -> Vec<(&'s str, usize)> {
        let case = nodes.iter().position(|n| n.kind() == "case");
        let before: Vec<_> = nodes[..case.unwrap_or(nodes.len())]
            .iter()
            .filter(|n| n.is_named())
            .copied()
            .collect();
        let subject = self.list(&before, 0);
        let Some(case) = case else {
            let (yes, no) = self.narrowed(&before);
            self.b.env.extend(yes);
            return no;
        };
        self.cases(&nodes[case + 1..], subject, &before);
        vec![]
    }

    /// Patterns up to a colon or arrow, then the guard.
    fn cases(&mut self, nodes: &[Node<'_>], subject: usize, value: &[Node<'_>]) {
        for node in nodes {
            if node.kind().ends_with("_pattern") {
                self.pattern(*node, subject, false);
                if let ([name], "object_pattern" | "variable_pattern") = (value, node.kind()) {
                    let parts = every(*node);
                    if name.kind() == "identifier" && parts[0].kind() == "type_identifier" {
                        let ty = self.ty(&parts, &mut 0);
                        let row = self.b.value(ty);
                        self.declare(*name, row);
                    }
                }
            } else if node.is_named() {
                self.visit(*node, 0);
                let yes = self.narrowed(&[*node]).0;
                self.b.env.extend(yes);
            }
        }
    }

    // Statements

    fn visit(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "identifier" => self.chain(&[node], expected),
            "string_literal" => {
                self.list(&children(node), 0);
                self.instance("String", &[])
            }
            "decimal_integer_literal" | "hex_integer_literal" => self.instance("int", &[]),
            "decimal_floating_point_literal" => self.instance("double", &[]),
            "true" | "false" => self.instance("bool", &[]),
            "null_literal" => self.b.add(json!(["null"])),
            "symbol_literal" => self.instance("Symbol", &[]),
            "this" => match self.class {
                Some(class) => self.b.add(json!(["this", class])),
                None => 0,
            },
            "super" => match self.class {
                Some(class) => self.b.add(json!(["base", class])),
                None => 0,
            },
            "list_literal" | "set_or_map_literal" => self.collection(node, expected),
            "record_literal" => {
                let (mut rows, mut names) = (Vec::new(), Vec::new());
                for (at, field) in children(node).into_iter().enumerate() {
                    let label = child(field, "label").and_then(|n| child(n, "identifier"));
                    names.push(label.map_or("", |n| self.b.text(n)));
                    let parts = children(field).into_iter().filter(|n| n.kind() != "label");
                    let part = self.component(expected, at);
                    rows.push(self.list(&parts.collect::<Vec<_>>(), part));
                }
                let ty = self.b.add(json!(["(", rows, names]));
                self.b.value(ty)
            }
            "function_expression" => self.lambda(node, expected),
            "await_expression" => {
                let row = self.list(&children(node), 0);
                self.wrap("W", row)
            }
            "unary_expression" => {
                let parts = children(node);
                let rest = parts.iter().filter(|n| !n.kind().ends_with("_operator"));
                let rest: Vec<_> = rest.copied().collect();
                let row = self.list(&rest, expected);
                match self.b.text(node).starts_with('!') {
                    true => self.instance("bool", &[]),
                    false => row,
                }
            }
            "parenthesized_expression"
            | "assignable_expression"
            | "postfix_expression"
            | "spread_element"
            | "function_expression_body" => {
                let parts = children(node);
                let rest = parts.iter().filter(|n| !n.kind().ends_with("_operator"));
                self.list(&rest.copied().collect::<Vec<_>>(), expected)
            }
            "additive_expression"
            | "multiplicative_expression"
            | "shift_expression"
            | "bitwise_and_expression"
            | "bitwise_or_expression"
            | "bitwise_xor_expression" => self.operands(node),
            "logical_and_expression" => self.block(|r| {
                let nodes = children(node);
                let mut at = 0;
                while at < nodes.len() {
                    let more = nodes[at + 1..].iter().take_while(|n| continues(n)).count();
                    r.chain(&nodes[at..=at + more], 0);
                    let yes = r.narrowed(&nodes[at..=at + more]).0;
                    r.b.env.extend(yes);
                    at += more + 1;
                }
                r.instance("bool", &[])
            }),
            "relational_expression" if self.generic_call(node).is_some() => {
                self.generic_call(node).map_or(0, |(callee, types, rest)| {
                    self.written_call(node, &callee, types, &rest)
                })
            }
            "logical_or_expression" | "equality_expression" | "relational_expression" => {
                self.list(&children(node), 0);
                self.instance("bool", &[])
            }
            "type_test_expression" => {
                for part in children(node) {
                    if part.kind() == "type_test" {
                        self.types(part);
                    }
                }
                let parts = children(node)
                    .into_iter()
                    .filter(|n| n.kind() != "type_test");
                self.list(&parts.collect::<Vec<_>>(), 0);
                self.instance("bool", &[])
            }
            "type_cast_expression" => {
                let parts = children(node)
                    .into_iter()
                    .filter(|n| n.kind() != "type_cast");
                self.list(&parts.collect::<Vec<_>>(), 0);
                let ty = child(node, "type_cast")
                    .map_or(0, |n| self.types(n).first().copied().unwrap_or(0));
                self.b.value(ty)
            }
            "conditional_expression" => {
                let nodes = every(node);
                let end = nodes.iter().position(|n| n.kind() == "?").unwrap_or(0);
                self.block(|r| {
                    let no = r.condition(&nodes[..end]);
                    let first = r.list(&fields(node, "consequence"), expected);
                    r.b.env.extend(no);
                    let second = r.list(&fields(node, "alternative"), expected);
                    r.known(vec![first, second])
                })
            }
            "if_null_expression" => {
                let first = self.list(&fields(node, "first"), 0);
                let second = self.list(&fields(node, "second"), first);
                self.known(vec![first, second])
            }
            "assignment_expression" => {
                let nodes = fields(node, "left");
                let left = self.list(&nodes, 0);
                if has(node, "=") {
                    self.written(nodes.last().copied());
                }
                self.list(&fields(node, "right"), left);
                left
            }
            "new_expression" | "const_object_expression" | "constructor_invocation" => {
                self.create(node)
            }
            "throw_expression" => {
                self.list(&children(node), 0);
                0
            }
            "switch_expression" => {
                let condition = node.child_by_field_name("condition");
                let subject = condition.map_or(0, |n| self.visit(n, 0));
                let value = condition.map_or(vec![], children);
                let mut rows = Vec::new();
                for case in children(node) {
                    if case.kind() == "switch_expression_case" {
                        let nodes = every(case);
                        let arrow = nodes.iter().position(|n| n.kind() == "=>").unwrap_or(0);
                        rows.push(self.block(|r| {
                            r.cases(&nodes[..arrow], subject, &value);
                            r.list(&nodes[(arrow + 1).min(nodes.len())..], expected)
                        }));
                    }
                }
                self.known(rows)
            }
            "switch_statement" => {
                let condition = node.child_by_field_name("condition");
                let subject = condition.map_or(0, |n| self.visit(n, 0));
                let value = condition.map_or(vec![], children);
                let body = node.child_by_field_name("body");
                for case in body.map(children).into_iter().flatten() {
                    let nodes = every(case);
                    let colon = nodes.iter().position(|n| n.kind() == ":").unwrap_or(0);
                    self.block(|r| {
                        if case.kind() == "switch_statement_case" {
                            r.cases(&nodes[1..colon.max(1)], subject, &value);
                        }
                        r.statements(&nodes[colon..]);
                    });
                }
                0
            }
            "block" => self.block(|r| {
                r.statements(&children(node));
                0
            }),
            "if_statement" | "if_element" => {
                self.branch(node, expected);
                0
            }
            "while_statement" => self.block(|r| {
                if let Some(condition) = node.child_by_field_name("condition") {
                    r.condition(&children(condition));
                }
                r.list(&fields(node, "body"), 0);
                0
            }),
            "for_statement" | "for_element" => self.block(|r| {
                if let Some(parts) = child(node, "for_loop_parts") {
                    r.loop_parts(parts);
                }
                r.list(&fields(node, "body"), expected)
            }),
            "try_statement" => {
                self.attempt(node);
                0
            }
            "return_statement" => {
                let expected = self.returns.last().map_or(0, |r| r.0);
                let row = self.list(&children(node), expected);
                if let Some(outer) = self.returns.last_mut() {
                    outer.1.push(row);
                }
                0
            }
            "local_variable_declaration" => {
                for part in children(node) {
                    self.local(part);
                }
                0
            }
            "local_function_declaration" => {
                let own = child(node, "lambda_expression").unwrap_or(node);
                let at = own.child_by_field_name("parameters");
                if let Some(at) = at.or_else(|| child(own, "function_signature")) {
                    let body = own.child_by_field_name("body");
                    let name = at.child_by_field_name("name");
                    // Its own name is visible inside.
                    let next = self.b.defs.len();
                    let row = self.b.add(json!(["D", next]));
                    if let Some(name) = name {
                        self.declare(name, row);
                    }
                    let class = self.class.take();
                    self.signature(at, at, false, None, &[]);
                    self.class = class;
                    if let (Some(body), true) = (body, self.b.defs.len() > next) {
                        self.inside(next, |r| {
                            if let Some(list) = child(at, "formal_parameter_list") {
                                r.parameters(list);
                            }
                            let result = r.b.defs[next]["r"].as_u64().unwrap_or_default();
                            let value = r.b.value(result as usize);
                            let found = r.returning(body, value);
                            if result == 0 {
                                let own = r.known(found);
                                let own = match (own, has(body, "async")) {
                                    (0, _) => 0,
                                    (_, true) => r.standard("Future", &[own]),
                                    _ => r.b.add(json!(["#", own])),
                                };
                                r.b.defs[next]["r"] = own.into();
                            }
                        });
                    }
                }
                0
            }
            "arguments" => {
                self.arguments(node, 0);
                0
            }
            "expression_statement" => self.list(&children(node), 0),
            kind if kind.ends_with("_builtin") || kind.ends_with("_operator") => 0,
            _ => {
                self.list(&children(node), 0);
                0
            }
        }
    }

    fn statements(&mut self, nodes: &[Node<'_>]) {
        for node in nodes {
            if node.kind() == "if_statement" {
                let no = self.branch(*node, 0);
                // `if (x is! A) return;`
                let end = node.child_by_field_name("consequence").is_some_and(leaves);
                if end && node.child_by_field_name("alternative").is_none() {
                    self.b.env.extend(no);
                }
            } else if node.is_named() {
                self.visit(*node, 0);
            }
        }
    }

    fn branch(&mut self, node: Node<'_>, expected: usize) -> Vec<(&'s str, usize)> {
        let nodes = every(node);
        let first = fields(node, "consequence");
        let end = nodes
            .iter()
            .position(|n| first.contains(n))
            .unwrap_or(nodes.len());
        let no = self.block(|r| {
            let no = r.condition(&nodes[1.min(end)..end]);
            r.list(&first, expected);
            no
        });
        self.block(|r| {
            r.b.env.extend(no.iter().copied());
            r.list(&fields(node, "alternative"), expected);
        });
        no
    }

    fn loop_parts(&mut self, node: Node<'_>) {
        let nodes = every(node);
        let Some(at) = nodes.iter().position(|n| n.kind() == "in") else {
            for part in children(node) {
                match part.kind() {
                    "local_variable_declaration" => {
                        self.visit(part, 0);
                    }
                    _ if continues(&part) => {}
                    _ => {
                        let start = nodes.iter().position(|n| *n == part).unwrap_or(0);
                        let more = nodes[start + 1..]
                            .iter()
                            .take_while(|n| continues(n))
                            .count();
                        self.chain(&nodes[start..=start + more], 0);
                    }
                }
            }
            return;
        };
        let values: Vec<_> = nodes[at + 1..]
            .iter()
            .filter(|n| n.is_named())
            .copied()
            .collect();
        let list = self.list(&values, 0);
        let item = self.wrap("E", list);
        if let Some(pattern) = nodes[..at].iter().find(|n| n.kind().ends_with("_pattern")) {
            self.pattern(*pattern, item, true);
            return;
        }
        let start = nodes[..at].iter().position(|n| {
            matches!(
                n.kind(),
                "type_identifier" | "void_type" | "record_type" | "function_type"
            )
        });
        let ty = start.map_or(0, |at| self.ty(&nodes, &mut { at }));
        let row = if ty == 0 { item } else { self.b.value(ty) };
        if let Some(name) = nodes[..at].iter().rfind(|n| n.kind() == "identifier") {
            self.declare(*name, row);
        }
    }

    fn attempt(&mut self, node: Node<'_>) {
        let nodes = every(node);
        let mut at = 0;
        // Type and names of the next handler.
        let (mut ty, mut names) = (0, Vec::new());
        while at < nodes.len() {
            match nodes[at].kind() {
                "type_identifier" => {
                    ty = self.ty(&nodes, &mut at);
                    continue;
                }
                "catch_clause" => {
                    let list = child(nodes[at], "catch_parameters");
                    names = list.map_or(vec![], children);
                }
                "block" => {
                    let (ty, names) = (std::mem::take(&mut ty), std::mem::take(&mut names));
                    self.block(|r| {
                        for (i, name) in names.into_iter().enumerate() {
                            let row = match i {
                                0 => r.b.value(ty),
                                _ => r.instance("StackTrace", &[]),
                            };
                            r.declare(name, row);
                        }
                        r.visit(nodes[at], 0);
                    });
                }
                "finally_clause" => {
                    self.list(&children(nodes[at]), 0);
                }
                _ => {}
            }
            at += 1;
        }
    }

    fn local(&mut self, node: Node<'_>) {
        let nodes = every(node);
        if node.kind() == "pattern_variable_declaration" {
            let equals = nodes
                .iter()
                .position(|n| n.kind() == "=")
                .unwrap_or(nodes.len());
            let value = nodes[equals..].iter().filter(|n| n.is_named());
            let value = self.list(&value.copied().collect::<Vec<_>>(), 0);
            if let Some(pattern) = nodes[..equals]
                .iter()
                .find(|n| n.kind().ends_with("_pattern"))
            {
                self.pattern(*pattern, value, true);
            }
            return;
        }
        let name = node.child_by_field_name("name");
        let end = nodes
            .iter()
            .position(|n| Some(*n) == name)
            .unwrap_or(nodes.len());
        let start = nodes[..end].iter().position(|n| {
            matches!(
                n.kind(),
                "type_identifier" | "void_type" | "record_type" | "function_type"
            )
        });
        let ty = start.map_or(0, |at| self.ty(&nodes, &mut { at }));
        let value = self.b.value(ty);
        let own = self.list(&fields(node, "value"), value);
        if let Some(name) = name {
            self.declare(name, if ty == 0 { own } else { value });
        }
        for more in children(node) {
            if more.kind() == "initialized_identifier" {
                let parts = children(more);
                let own = self.list(&parts[1.min(parts.len())..], value);
                if let Some(name) = parts.first() {
                    self.declare(*name, if ty == 0 { own } else { value });
                }
            }
        }
    }

    fn collection(&mut self, node: Node<'_>, expected: usize) -> usize {
        let given = child(node, "type_arguments").map(|n| self.types(n));
        let items: Vec<_> = children(node)
            .into_iter()
            .filter(|n| n.kind() != "type_arguments")
            .collect();
        let map = given.as_ref().map_or_else(
            || {
                node.kind() == "set_or_map_literal"
                    && (items.is_empty() || items.iter().any(|n| n.kind() == "pair"))
            },
            |g| g.len() == 2,
        );
        if map {
            let value = match given.as_deref() {
                Some([_, value]) => self.b.value(*value),
                _ => self.wrap("I", expected),
            };
            let (mut keys, mut values) = (Vec::new(), Vec::new());
            for item in items {
                if item.kind() == "pair" {
                    keys.push(self.list(&fields(item, "key"), 0));
                    values.push(self.list(&fields(item, "value"), value));
                } else {
                    self.visit(item, value);
                }
            }
            return match given {
                Some(given) => self.instance("Map", &given),
                None => {
                    let args = [self.known(keys), self.known(values)];
                    let own = self.instance("Map", &args);
                    self.either(expected, own)
                }
            };
        }
        let item = match given.as_deref() {
            Some([only]) => self.b.value(*only),
            _ => self.wrap("E", expected),
        };
        let wanted = if given.is_none() { item } else { 0 };
        let mut rows = Vec::new();
        let mut at = 0;
        while at < items.len() {
            let more = items[at + 1..].iter().take_while(|n| continues(n)).count();
            let row = match items[at].kind() {
                "spread_element" => {
                    let row = self.visit(items[at], expected);
                    self.wrap("E", row)
                }
                _ => self.chain(&items[at..=at + more], item),
            };
            rows.push(row);
            at += more + 1;
        }
        let name = if node.kind() == "list_literal" {
            "List"
        } else {
            "Set"
        };
        match given {
            Some(given) => self.instance(name, &given),
            None => {
                let own = self.known(rows);
                let own = match wanted {
                    0 => own,
                    _ => self.either(wanted, own),
                };
                self.instance(name, &[own])
            }
        }
    }

    /// `new A.named(1)`, `const A(1)`
    fn create(&mut self, node: Node<'_>) -> usize {
        let nodes = every(node);
        let mut at = nodes
            .iter()
            .position(|n| n.kind() == "type_identifier")
            .unwrap_or(0);
        let first = nodes[at];
        let ty = self.ty(&nodes, &mut at);
        let mut callee = ty;
        let mut name = self.b.text(first);
        if let Some(made) = child(node, "identifier") {
            name = self.b.text(made);
            callee = self.member_of(ty, name);
        }
        let fresh = node.kind() == "new_expression";
        let site = self
            .b
            .site(node, "call", if fresh { self.b.text(first) } else { name });
        let row = match child(node, "arguments") {
            Some(list) => self.make(list, callee),
            None => callee,
        };
        site(&mut self.b, if fresh { ty } else { row });
        row
    }
}
