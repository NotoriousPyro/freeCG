// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Reads the facts of a Java file. See `facts` for the tables.

use super::facts::{child, children, has, Builder, Import, Member, Op, Parameter, Type};
use tree_sitter::Node;

struct Reader<'b, 's> {
    b: &'b mut Builder<'s>,
    /// Declared result of the enclosing method or lambda.
    result: usize,
    /// Values that the enclosing lambda returns.
    returned: Vec<usize>,
}

pub(crate) fn read<'s>(b: &mut Builder<'s>, root: Node<'_>) {
    let mut reader = Reader {
        b,
        result: 0,
        returned: Vec::new(),
    };
    for node in children(root) {
        reader.top(node);
    }
}

fn is_type_declaration(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration"
    )
}

/// Name of a type node without arguments and qualifier.
fn simple<'t>(node: Node<'t>) -> Node<'t> {
    match node.kind() {
        "generic_type" | "scoped_type_identifier" | "annotated_type" => {
            let inner = children(node);
            let named = |n: &&Node<'t>| {
                matches!(
                    n.kind(),
                    "type_identifier" | "scoped_type_identifier" | "generic_type"
                )
            };
            inner.iter().rfind(named).map_or(node, |n| simple(*n))
        }
        _ => node,
    }
}

impl<'s> Reader<'_, 's> {
    fn top(&mut self, node: Node<'_>) {
        match node.kind() {
            "package_declaration" => {
                let name = children(node)
                    .into_iter()
                    .rfind(|n| matches!(n.kind(), "scoped_identifier" | "identifier"));
                let name = name.map(|n| self.dotted(n));
                self.b.facts.scopes[0].package = name;
            }
            "import_declaration" => self.import(node),
            _ => self.statement(node),
        }
    }

    /// Source text of a qualified name without spaces and comments.
    fn dotted(&self, node: Node<'_>) -> String {
        match (
            node.child_by_field_name("scope"),
            node.child_by_field_name("name"),
        ) {
            (Some(scope), Some(name)) => format!("{}.{}", self.dotted(scope), self.b.text(name)),
            _ => self.b.text(node).to_owned(),
        }
    }

    fn import(&mut self, node: Node<'_>) {
        let Some(path) = children(node)
            .into_iter()
            .find(|n| matches!(n.kind(), "scoped_identifier" | "identifier"))
            .map(|n| self.dotted(n))
        else {
            return;
        };
        let fixed = has(node, "static");
        let all = child(node, "asterisk").is_some();
        let name = path.rsplit('.').next().unwrap_or_default().to_owned();
        if !all {
            let row = self.b.row(Op::Import, &path, vec![usize::from(fixed)]);
            self.b.site(node, "import", &name, row);
        }
        self.b.facts.scopes[0].imports.push(Import {
            name: if all { String::new() } else { name },
            path,
            fixed,
            ..Import::default()
        });
    }

    // Types

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let name = self.b.text(node);
                let row = self.b.row(Op::Type, name, vec![self.b.scope]);
                self.b.site(node, "type", name, row);
                row
            }
            "scoped_type_identifier" | "generic_type" => self.named(node, vec![]),
            "integral_type" | "floating_point_type" | "boolean_type" | "void_type" => {
                self.b.row(Op::Primitive, self.b.text(node), vec![])
            }
            "array_type" => {
                let element = node
                    .child_by_field_name("element")
                    .map_or(0, |n| self.ty(n));
                let dimensions = node.child_by_field_name("dimensions");
                self.array(element, dimensions)
            }
            // A bound stands for the wildcard.
            "wildcard" => children(node)
                .into_iter()
                .rfind(|n| !n.kind().ends_with("annotation") && n.kind() != "super")
                .map_or(0, |n| self.ty(n)),
            "annotated_type" => {
                let inner = children(node);
                for mark in inner.iter().filter(|n| n.kind().ends_with("annotation")) {
                    self.annotation(*mark);
                }
                inner.last().map_or(0, |n| self.ty(*n))
            }
            _ => 0,
        }
    }

    fn named(&mut self, node: Node<'_>, arguments: Vec<usize>) -> usize {
        match node.kind() {
            "generic_type" => {
                let parts = children(node);
                let mut types = Vec::new();
                let base = parts.first().copied();
                // The base comes first in the source, but needs its arguments.
                for argument in child(node, "type_arguments").map(children).iter().flatten() {
                    types.push(self.ty(*argument));
                }
                base.map_or(0, |n| self.named(n, types))
            }
            "scoped_type_identifier" => {
                let path = self.path(node);
                let name = simple(node);
                for part in children(node) {
                    if part.kind() != "type_identifier" || part.id() != name.id() {
                        self.ty(part);
                    }
                }
                let mut at = vec![self.b.scope];
                at.extend(arguments);
                let row = self.b.row(Op::Type, &path, at);
                self.b.site(name, "type", self.b.text(name), row);
                self.b.site(node, "type", self.b.text(name), row);
                row
            }
            _ => {
                let plain = self.ty(node);
                if arguments.is_empty() {
                    return plain;
                }
                let mut at = vec![self.b.scope];
                at.extend(arguments);
                self.b.row(Op::Type, self.b.text(node), at)
            }
        }
    }

    fn path(&self, node: Node<'_>) -> String {
        match node.kind() {
            "scoped_type_identifier" | "generic_type" => {
                let parts = children(node);
                let parts = parts.iter().filter(|n| {
                    matches!(
                        n.kind(),
                        "type_identifier" | "scoped_type_identifier" | "generic_type"
                    )
                });
                let parts: Vec<_> = parts.map(|n| self.path(*n)).collect();
                parts.join(".")
            }
            _ => self.b.text(node).to_owned(),
        }
    }

    fn array(&mut self, element: usize, dimensions: Option<Node<'_>>) -> usize {
        let count = dimensions.map_or(0, |n| self.b.text(n).matches('[').count());
        (0..count).fold(element, |row, _| self.b.row(Op::Array, "", vec![row]))
    }

    fn annotation(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let path = self.dotted(name);
        let row = self.b.row(Op::Type, &path, vec![self.b.scope]);
        let last = path.rsplit('.').next().unwrap_or(&path).to_owned();
        self.b.site(node, "mark", &last, row);
        for argument in node
            .child_by_field_name("arguments")
            .map(children)
            .iter()
            .flatten()
        {
            self.expression(*argument, 0);
        }
    }

    /// Modifier words. Annotations are visited on the way.
    fn marks(&mut self, node: Node<'_>) -> Vec<String> {
        let Some(modifiers) = child(node, "modifiers") else {
            return Vec::new();
        };
        let mut cursor = modifiers.walk();
        let all: Vec<_> = modifiers.children(&mut cursor).collect();
        let mut marks = Vec::new();
        for modifier in all {
            match modifier.kind() {
                "annotation" | "marker_annotation" => self.annotation(modifier),
                word @ ("static" | "private" | "abstract" | "default") => {
                    marks.push(word.to_owned())
                }
                _ => {}
            }
        }
        marks
    }

    // Declarations

    fn generics(&mut self, node: Node<'_>) {
        let parameters = node.child_by_field_name("type_parameters");
        let parameters = parameters.or_else(|| child(node, "type_parameters"));
        for parameter in parameters.map(children).iter().flatten() {
            let Some(name) = child(*parameter, "type_identifier") else {
                continue;
            };
            let scope = self.b.scope;
            let at = self.b.facts.scopes[scope].generics.len();
            let name = self.b.text(name).to_owned();
            self.b.facts.scopes[scope].generics.push((name, vec![]));
            let bounds = child(*parameter, "type_bound").map(children);
            let bounds: Vec<_> = bounds.iter().flatten().map(|n| self.ty(*n)).collect();
            self.b.facts.scopes[scope].generics[at].1 = bounds;
        }
    }

    fn type_declaration(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.b.text(name);
        let mut marks = self.marks(node);
        let kind = node.kind().split('_').next().unwrap_or_default();
        if kind != "class" {
            marks.push("static".into());
        }
        let own = self.b.row(Op::Type, name, vec![self.b.scope]);
        let header = self.b.open();
        let mut supers = Vec::new();
        self.b.within(header, |b| {
            let mut reader = Reader {
                b,
                result: 0,
                returned: vec![],
            };
            reader.generics(node);
            for part in children(node) {
                match part.kind() {
                    "superclass" => supers.extend(children(part).iter().map(|n| reader.ty(*n))),
                    "super_interfaces" | "extends_interfaces" => {
                        let list = child(part, "type_list").map(children);
                        supers.extend(list.iter().flatten().map(|n| reader.ty(*n)));
                    }
                    _ => {}
                }
            }
        });
        match kind {
            "enum" => supers.push(self.b.named("java.lang.Enum", vec![own])),
            "record" => supers.push(self.b.named("java.lang.Record", vec![])),
            "annotation" => supers.push(self.b.named("java.lang.annotation.Annotation", vec![])),
            _ => {}
        }
        let place = self.b.place(node);
        let ty = Type {
            name: name.to_owned(),
            kind: kind.to_owned(),
            place,
            supers,
            marks,
            ..Type::default()
        };
        let (number, scope) = self.b.define(ty, header);
        self.b.within(scope, |b| {
            let mut reader = Reader {
                b,
                result: 0,
                returned: vec![],
            };
            if kind == "enum" {
                let list = reader.b.row(Op::Array, "", vec![own]);
                for (name, result, optional) in [("values", list, false), ("valueOf", own, true)] {
                    let text = reader.b.named("java.lang.String", vec![]);
                    let argument = Parameter {
                        name: String::new(),
                        ty: text,
                        optional: false,
                    };
                    let member = Member {
                        name: name.into(),
                        kind: "method".into(),
                        scope,
                        parameters: Vec::from_iter(optional.then_some(argument)),
                        result,
                        marks: vec!["static".into()],
                        ..Member::default()
                    };
                    reader.b.declare(member, Some(number));
                }
            }
            if kind == "record" {
                reader.components(node, number, scope);
            }
            if let Some(body) = node.child_by_field_name("body") {
                reader.body(body, number, kind, own);
            }
        });
    }

    /// Fields, accessors and the constructor that a record header declares.
    fn components(&mut self, node: Node<'_>, owner: usize, scope: usize) {
        let list = node.child_by_field_name("parameters");
        let parameters = list.map_or(vec![], |n| self.parameters(n).0);
        let new = Member {
            name: self.b.facts.types[owner].name.clone(),
            kind: "new".into(),
            scope,
            parameters: parameters.clone(),
            ..Member::default()
        };
        self.b.declare(new, Some(owner));
        for parameter in parameters {
            for kind in ["field", "method"] {
                let member = Member {
                    name: parameter.name.clone(),
                    kind: kind.into(),
                    scope,
                    result: parameter.ty,
                    ..Member::default()
                };
                self.b.declare(member, Some(owner));
            }
        }
    }

    fn body(&mut self, body: Node<'_>, owner: usize, kind: &str, own: usize) {
        for node in children(body) {
            match node.kind() {
                "enum_constant" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        let member = Member {
                            name: self.b.text(name).to_owned(),
                            kind: "field".into(),
                            place: self.b.place(node),
                            scope: self.b.scope,
                            result: own,
                            marks: vec!["static".into()],
                            ..Member::default()
                        };
                        self.b.declare(member, Some(owner));
                    }
                }
                "enum_body_declarations" => self.body(node, owner, kind, own),
                "field_declaration" | "constant_declaration" => self.field(node, owner, kind),
                "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "annotation_type_element_declaration" => self.method(node, owner, kind),
                "static_initializer" => {
                    if let Some(block) = child(node, "block") {
                        self.statement(block);
                    }
                }
                _ => self.statement(node),
            }
        }
    }

    fn field(&mut self, node: Node<'_>, owner: usize, kind: &str) {
        let mut marks = self.marks(node);
        if matches!(kind, "interface" | "annotation") {
            marks.push("static".into());
        }
        let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
        for declarator in children(node) {
            let Some(name) = declarator.child_by_field_name("name") else {
                continue;
            };
            let result = self.array(ty, declarator.child_by_field_name("dimensions"));
            let member = Member {
                name: self.b.text(name).to_owned(),
                kind: "field".into(),
                place: self.b.place(declarator),
                scope: self.b.scope,
                result,
                marks: marks.clone(),
                ..Member::default()
            };
            self.b.declare(member, Some(owner));
            if let Some(value) = declarator.child_by_field_name("value") {
                self.b.block(|b| {
                    let mut reader = Reader {
                        b,
                        result: 0,
                        returned: vec![],
                    };
                    reader.initializer(value, result);
                });
            }
        }
    }

    fn method(&mut self, node: Node<'_>, owner: usize, kind: &str) {
        let mut marks = self.marks(node);
        let body = node.child_by_field_name("body");
        if body.is_none()
            && matches!(kind, "interface" | "annotation")
            && !marks.iter().any(|m| m == "static" || m == "default")
        {
            marks.push("abstract".into());
        }
        let scope = self.b.open();
        self.b.within(scope, |b| {
            let mut reader = Reader {
                b,
                result: 0,
                returned: vec![],
            };
            reader.generics(node);
            let ty = node.child_by_field_name("type").map_or(0, |n| reader.ty(n));
            let result = reader.array(ty, node.child_by_field_name("dimensions"));
            let list = node.child_by_field_name("parameters");
            let (parameters, variadic) =
                list.map_or_else(Default::default, |n| reader.parameters(n));
            if variadic {
                marks.push("variadic".into());
            }
            if node.kind() == "compact_constructor_declaration" {
                for number in reader.b.facts.types[owner].members.clone() {
                    let member = &reader.b.facts.members[number];
                    if member.kind == "field" {
                        let (name, row) = (member.name.clone(), member.result);
                        reader.b.local(&name, row);
                    }
                }
            } else {
                let name = node.child_by_field_name("name");
                let constructor = node.kind() == "constructor_declaration";
                let member = Member {
                    name: name.map_or(String::new(), |n| reader.b.text(n).to_owned()),
                    kind: if constructor { "new" } else { "method" }.into(),
                    place: reader.b.place(node),
                    scope,
                    parameters,
                    result,
                    marks,
                    ..Member::default()
                };
                reader.b.declare(member, Some(owner));
            }
            reader.result = result;
            if let Some(body) = body {
                reader.statement(body);
            }
        });
    }

    /// Parameters, which also become local names, and whether the last repeats.
    fn parameters(&mut self, node: Node<'_>) -> (Vec<Parameter>, bool) {
        let (mut all, mut variadic) = (Vec::new(), false);
        for parameter in children(node) {
            let (ty, name) = match parameter.kind() {
                "formal_parameter" => {
                    self.marks(parameter);
                    let ty = parameter
                        .child_by_field_name("type")
                        .map_or(0, |n| self.ty(n));
                    let ty = self.array(ty, parameter.child_by_field_name("dimensions"));
                    (ty, parameter.child_by_field_name("name"))
                }
                "spread_parameter" => {
                    variadic = true;
                    self.marks(parameter);
                    let parts = children(parameter);
                    let ty = parts
                        .iter()
                        .find(|n| !matches!(n.kind(), "modifiers" | "variable_declarator"));
                    let ty = ty.map_or(0, |n| self.ty(*n));
                    let name = child(parameter, "variable_declarator");
                    let name = name.and_then(|n| n.child_by_field_name("name"));
                    (self.b.row(Op::Array, "", vec![ty]), name)
                }
                _ => continue,
            };
            let name = name.map_or("", |n| self.b.text(n));
            // `var` leaves the type of a lambda parameter open.
            self.b.local(name, ty);
            all.push(Parameter {
                name: name.to_owned(),
                ty,
                optional: false,
            });
        }
        (all, variadic)
    }

    // Statements

    fn all(&mut self, node: Node<'_>) {
        for inner in children(node) {
            self.statement(inner);
        }
    }

    fn statement(&mut self, node: Node<'_>) {
        match node.kind() {
            kind if is_type_declaration(kind) => self.type_declaration(node),
            "local_variable_declaration" => {
                self.marks(node);
                let ty = node.child_by_field_name("type");
                let inferred = ty.is_some_and(|n| self.b.text(n) == "var");
                let ty = ty.filter(|_| !inferred).map_or(0, |n| self.ty(n));
                for declarator in children(node) {
                    let Some(name) = declarator.child_by_field_name("name") else {
                        continue;
                    };
                    let own = self.array(ty, declarator.child_by_field_name("dimensions"));
                    let value = declarator.child_by_field_name("value");
                    let value = value.map_or(0, |n| self.initializer(n, own));
                    self.b
                        .local(self.b.text(name), if inferred { value } else { own });
                }
            }
            "enhanced_for_statement" => self.scoped(|r| {
                r.marks(node);
                let value = node
                    .child_by_field_name("value")
                    .map_or(0, |n| r.expression(n, 0));
                let ty = node.child_by_field_name("type");
                let ty = match ty.filter(|n| r.b.text(*n) != "var") {
                    Some(ty) => r.ty(ty),
                    None => r.b.row(Op::Element, "", vec![value]),
                };
                let ty = r.array(ty, node.child_by_field_name("dimensions"));
                if let Some(name) = node.child_by_field_name("name") {
                    r.b.local(r.b.text(name), ty);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    r.statement(body);
                }
            }),
            "catch_clause" => self.scoped(|r| {
                if let Some(parameter) = child(node, "catch_formal_parameter") {
                    r.marks(parameter);
                    let types = child(parameter, "catch_type").map(children);
                    let types: Vec<_> = types.iter().flatten().map(|n| r.ty(*n)).collect();
                    let ty = match types[..] {
                        [only] => only,
                        _ => r.b.row(Op::Either, "", types),
                    };
                    if let Some(name) = parameter.child_by_field_name("name") {
                        r.b.local(r.b.text(name), ty);
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    r.statement(body);
                }
            }),
            "resource" => {
                self.marks(node);
                let value = node
                    .child_by_field_name("value")
                    .map_or(0, |n| self.expression(n, 0));
                let Some(name) = node.child_by_field_name("name") else {
                    return self.all(node);
                };
                let ty = node.child_by_field_name("type");
                let ty = match ty.filter(|n| self.b.text(*n) != "var") {
                    Some(ty) => self.ty(ty),
                    None => value,
                };
                self.b.local(self.b.text(name), ty);
            }
            "block"
            | "constructor_body"
            | "for_statement"
            | "try_with_resources_statement"
            | "switch_block"
            | "switch_rule"
            | "while_statement" => self.scoped(|r| r.all(node)),
            "return_statement" | "yield_statement" => {
                for value in children(node) {
                    let expected = if node.kind() == "return_statement" {
                        self.result
                    } else {
                        0
                    };
                    let row = self.expression(value, expected);
                    self.returned.push(row);
                }
            }
            "type_pattern" | "record_pattern_component" => {
                if let [ty, .., name] = children(node)[..] {
                    let ty = if self.b.text(ty) == "var" {
                        0
                    } else {
                        self.ty(ty)
                    };
                    self.b.local(self.b.text(name), ty);
                }
            }
            "record_pattern" => {
                for part in children(node) {
                    match part.kind() {
                        "identifier" | "generic_type" => {
                            self.ty(part);
                        }
                        _ => self.all(part),
                    }
                }
            }
            "labeled_statement" | "break_statement" | "continue_statement" => {
                for inner in children(node)
                    .into_iter()
                    .filter(|n| n.kind() != "identifier")
                {
                    self.statement(inner);
                }
            }
            "modifiers" => {}
            // Wrappers of statements and expressions.
            "ERROR"
            | "expression_statement"
            | "if_statement"
            | "do_statement"
            | "try_statement"
            | "finally_clause"
            | "synchronized_statement"
            | "throw_statement"
            | "assert_statement"
            | "switch_block_statement_group"
            | "switch_label"
            | "pattern"
            | "guard"
            | "resource_specification"
            | "explicit_constructor_invocation"
            | "record_pattern_body" => self.all(node),
            _ => {
                self.expression(node, 0);
            }
        }
    }

    fn scoped(&mut self, run: impl FnOnce(&mut Reader<'_, 's>)) {
        let known = self.b.env.len();
        run(self);
        self.b.env.truncate(known);
    }

    // Expressions

    fn initializer(&mut self, node: Node<'_>, ty: usize) -> usize {
        if node.kind() == "array_initializer" {
            let row = &self.b.facts.rows[ty];
            let element = if row.op == Op::Array { row.at[0] } else { 0 };
            for value in children(node) {
                self.initializer(value, element);
            }
            return ty;
        }
        self.expression(node, ty)
    }

    fn text_type(&mut self) -> usize {
        self.b.named("java.lang.String", vec![])
    }

    fn expression(&mut self, node: Node<'_>, expected: usize) -> usize {
        let primitive = match node.kind() {
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal" => {
                let long = self.b.text(node).ends_with(['l', 'L']);
                Some(if long { "long" } else { "int" })
            }
            "decimal_floating_point_literal" | "hex_floating_point_literal" => {
                let float = self.b.text(node).ends_with(['f', 'F']);
                Some(if float { "float" } else { "double" })
            }
            "true" | "false" => Some("boolean"),
            "character_literal" => Some("char"),
            "null_literal" => Some("null"),
            _ => None,
        };
        if let Some(name) = primitive {
            return self.b.row(Op::Primitive, name, vec![]);
        }
        match node.kind() {
            "identifier" => self.b.value(self.b.text(node)),
            "string_literal" => {
                for part in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "string_interpolation")
                {
                    self.all(part);
                }
                self.text_type()
            }
            "this" => self.b.row(Op::This, "", vec![self.b.scope]),
            "super" => self.b.row(Op::Super, "", vec![self.b.scope]),
            "class_literal" => {
                let ty = children(node).first().map_or(0, |n| self.ty(*n));
                self.b.row(Op::Class, "", vec![ty])
            }
            "parenthesized_expression" => children(node)
                .first()
                .map_or(0, |n| self.expression(*n, expected)),
            "method_invocation" => self.call(node, expected),
            "object_creation_expression" => self.creation(node, expected),
            "field_access" => self.access(node),
            "array_access" => {
                let array = node
                    .child_by_field_name("array")
                    .map_or(0, |n| self.expression(n, 0));
                if let Some(index) = node.child_by_field_name("index") {
                    self.expression(index, 0);
                }
                self.b.row(Op::Element, "", vec![array])
            }
            "array_creation_expression" => {
                let mut row = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                for part in children(node) {
                    match part.kind() {
                        "dimensions_expr" => {
                            self.all(part);
                            row = self.b.row(Op::Array, "", vec![row]);
                        }
                        "dimensions" => row = self.array(row, Some(part)),
                        "array_initializer" => {
                            self.initializer(part, row);
                        }
                        _ => {}
                    }
                }
                row
            }
            "lambda_expression" => self.lambda(node, expected),
            "method_reference" => self.reference(node, expected),
            "cast_expression" => {
                let mut cursor = node.walk();
                let types: Vec<_> = node.children_by_field_name("type", &mut cursor).collect();
                let types: Vec<_> = types.into_iter().map(|n| self.ty(n)).collect();
                let ty = match types[..] {
                    [only] => only,
                    _ => self.b.row(Op::All, "", types),
                };
                if let Some(value) = node.child_by_field_name("value") {
                    self.expression(value, ty);
                }
                ty
            }
            "assignment_expression" => {
                let left = node
                    .child_by_field_name("left")
                    .map_or(0, |n| self.expression(n, 0));
                if let Some(right) = node.child_by_field_name("right") {
                    self.expression(right, left);
                }
                left
            }
            "binary_expression" => {
                let sides = ["left", "right"].map(|side| {
                    node.child_by_field_name(side)
                        .map_or(0, |n| self.expression(n, 0))
                });
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.b.text(n));
                self.b.row(Op::Operator, operator, sides.to_vec())
            }
            "unary_expression" => {
                let operand = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.expression(n, 0));
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.b.text(n));
                self.b.row(Op::Operator, operator, vec![operand])
            }
            "update_expression" => children(node).first().map_or(0, |n| self.expression(*n, 0)),
            "ternary_expression" => {
                if let Some(condition) = node.child_by_field_name("condition") {
                    self.expression(condition, 0);
                }
                let sides = ["consequence", "alternative"].map(|side| {
                    node.child_by_field_name(side)
                        .map_or(0, |n| self.expression(n, expected))
                });
                self.b.row(Op::Either, "", sides.to_vec())
            }
            "instanceof_expression" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.expression(left, 0);
                }
                let ty = node.child_by_field_name("right").map_or(0, |n| self.ty(n));
                if let Some(name) = node.child_by_field_name("name") {
                    self.b.local(self.b.text(name), ty);
                }
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.statement(pattern);
                }
                self.b.row(Op::Primitive, "boolean", vec![])
            }
            "switch_expression" => {
                if let Some(value) = node.child_by_field_name("condition") {
                    self.expression(value, 0);
                }
                let mut values = Vec::new();
                for rule in node
                    .child_by_field_name("body")
                    .map(children)
                    .iter()
                    .flatten()
                {
                    self.scoped(|r| {
                        for part in children(*rule) {
                            let inner = children(part);
                            if let ("expression_statement", [value]) = (part.kind(), &inner[..]) {
                                values.push(r.expression(*value, expected));
                            } else {
                                r.statement(part);
                            }
                        }
                    });
                }
                self.b.row(Op::Either, "", values)
            }
            "annotation" | "marker_annotation" => {
                self.annotation(node);
                0
            }
            "element_value_pair" => node
                .child_by_field_name("value")
                .map_or(0, |n| self.expression(n, 0)),
            _ => {
                self.all(node);
                0
            }
        }
    }

    fn access(&mut self, node: Node<'_>) -> usize {
        let (Some(object), Some(field)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("field"),
        ) else {
            return 0;
        };
        if field.kind() == "this" {
            let path = self.b.text(object);
            if object.kind() == "identifier" {
                let row = self.b.row(Op::Type, path, vec![self.b.scope]);
                self.b.site(object, "type", path, row);
            }
            return self.b.row(Op::This, path, vec![self.b.scope]);
        }
        let owner = if has(node, "super") && object.kind() != "super" {
            let path = self.b.text(object);
            self.b.row(Op::Super, path, vec![self.b.scope])
        } else {
            self.expression(object, 0)
        };
        self.mention(object, owner);
        self.b
            .row(Op::Field, self.b.text(field), vec![owner, self.b.scope])
    }

    /// The name in front of a member can be a type.
    fn mention(&mut self, object: Node<'_>, row: usize) {
        let name = match object.kind() {
            "field_access" => object.child_by_field_name("field"),
            "identifier" => Some(object),
            _ => None,
        };
        if let Some(name) = name {
            self.b.site(name, "type", self.b.text(name), row);
        }
    }

    fn arguments(&mut self, node: Option<Node<'_>>, call: usize) -> Vec<usize> {
        let mut rows = Vec::new();
        for (at, argument) in node.map(children).iter().flatten().enumerate() {
            let slot = self.b.row(Op::Slot, &at.to_string(), vec![call]);
            rows.push(self.expression(*argument, slot));
        }
        rows
    }

    fn call(&mut self, node: Node<'_>, expected: usize) -> usize {
        let Some(name) = node.child_by_field_name("name") else {
            return 0;
        };
        let name = self.b.text(name);
        let row = self.b.reserve();
        self.b.site(node, "call", name, row);
        let owner = match node.child_by_field_name("object") {
            Some(object) if object.kind() != "super" && has(node, "super") => {
                let path = self.b.text(object);
                self.b.row(Op::Super, path, vec![self.b.scope])
            }
            Some(object) => {
                let owner = self.expression(object, 0);
                self.mention(object, owner);
                owner
            }
            None => 0,
        };
        let types = node.child_by_field_name("type_arguments").map(children);
        let types: Vec<_> = types.iter().flatten().map(|n| self.ty(*n)).collect();
        let mut at = vec![self.b.scope, owner, expected, types.len()];
        at.extend(types);
        at.extend(self.arguments(node.child_by_field_name("arguments"), row));
        self.b.fill(row, Op::Call, name, at);
        row
    }

    fn creation(&mut self, node: Node<'_>, expected: usize) -> usize {
        let Some(target) = node.child_by_field_name("type") else {
            return 0;
        };
        let name = self.b.text(simple(target));
        let row = self.b.reserve();
        self.b.site(node, "new", name, row);
        // `outer.new Inner()` names a member of the type of `outer`.
        let outer = children(node).into_iter().next();
        let outer = outer.filter(|n| n.start_byte() < target.start_byte());
        let outer = outer.filter(|n| {
            !matches!(
                n.kind(),
                "type_arguments" | "annotation" | "marker_annotation"
            )
        });
        let outer = outer.map_or(0, |n| self.expression(n, 0));
        let ty = if outer == 0 {
            self.ty(target)
        } else {
            self.b.row(Op::Field, name, vec![outer, self.b.scope])
        };
        let mut at = vec![self.b.scope, ty, expected];
        at.extend(self.arguments(node.child_by_field_name("arguments"), row));
        self.b.fill(row, Op::New, "", at);
        if let Some(body) = child(node, "class_body") {
            // The extractor gives this site the line before.
            let (line, column) = self.b.place(target);
            self.b.site_at((line - 1, column), "type", name, ty);
            let header = self.b.open();
            let anonymous = Type {
                kind: "class".into(),
                supers: vec![ty],
                ..Type::default()
            };
            let (number, scope) = self.b.define(anonymous, header);
            self.b.within(scope, |b| {
                Reader {
                    b,
                    result: 0,
                    returned: vec![],
                }
                .body(body, number, "class", ty);
            });
            // The value has the type of the body.
            return self.b.row(Op::This, "", vec![scope]);
        }
        row
    }

    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        let row = self.b.reserve();
        let known = self.b.env.len();
        let mut parameters = Vec::new();
        if let Some(list) = node.child_by_field_name("parameters") {
            if list.kind() == "formal_parameters" {
                parameters.extend(self.parameters(list).0.iter().map(|p| p.ty));
            } else {
                let names = if list.kind() == "identifier" {
                    vec![list]
                } else {
                    children(list)
                };
                for (at, name) in names.into_iter().enumerate() {
                    let ty = self.b.row(Op::Parameter, &at.to_string(), vec![expected]);
                    self.b.local(self.b.text(name), ty);
                    parameters.push(ty);
                }
            }
        }
        let (mut result, mut shape) = (0, "block");
        if let Some(body) = node.child_by_field_name("body") {
            if body.kind() == "block" {
                let outer = (
                    std::mem::take(&mut self.returned),
                    std::mem::take(&mut self.result),
                );
                self.statement(body);
                let returned = std::mem::replace(&mut self.returned, outer.0);
                self.result = outer.1;
                if !returned.is_empty() {
                    shape = "value";
                    result = self.b.row(Op::Either, "", returned);
                } else if children(body)
                    .last()
                    .is_some_and(|n| n.kind() == "throw_statement")
                {
                    shape = "never";
                }
            } else {
                result = self.expression(body, 0);
                shape = match body.kind() {
                    "method_invocation"
                    | "object_creation_expression"
                    | "assignment_expression"
                    | "update_expression" => "statement",
                    _ => "expression",
                };
            }
        }
        self.b.env.truncate(known);
        let mut at = vec![result, expected, parameters.len()];
        at.extend(parameters);
        self.b.fill(row, Op::Lambda, shape, at);
        row
    }

    fn reference(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let Some(owner) = parts.first() else {
            return 0;
        };
        let new = has(node, "new");
        let name = parts
            .last()
            .filter(|n| n.kind() == "identifier" && n.id() != owner.id());
        let site = name.copied();
        let name = if new {
            "new"
        } else {
            site.map_or("", |n| self.b.text(n))
        };
        let object = match owner.kind() {
            "generic_type"
            | "array_type"
            | "scoped_type_identifier"
            | "integral_type"
            | "floating_point_type"
            | "boolean_type"
            | "type_identifier" => {
                let ty = self.ty(*owner);
                // Marks a type where a value could stand.
                self.b.row(Op::Class, "type", vec![ty])
            }
            _ => {
                let object = self.expression(*owner, 0);
                self.mention(*owner, object);
                object
            }
        };
        let row = self
            .b
            .row(Op::Method, name, vec![self.b.scope, object, expected]);
        if let Some(site) = site {
            self.b.site(site, "method", name, row);
        }
        row
    }
}
