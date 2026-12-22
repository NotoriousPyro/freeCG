// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Reads the facts of a Kotlin file. See `java::facts` for the tables and `java` for
//! what they are used for.
//!
//! The grammar has no field names, so children are told apart by kind and order. Many
//! files contain syntax that it does not know. The parts around it are still read.

use super::java::facts::{child, children, has, Builder, Import, Member, Op, Parameter, Type};
use tree_sitter::Node;

mod mend;
pub(crate) use mend::mend;

#[cfg(test)]
mod tests;

/// Signatures of the standard library that types often depend on, by hand.
pub(super) const LIBRARY: &str = include_str!("stdlib.txt");

struct Reader<'b, 's> {
    b: &'b mut Builder<'s>,
    /// Declared result of the enclosing function.
    result: usize,
}

pub(super) fn read<'s>(b: &mut Builder<'s>, root: Node<'_>) {
    let mut reader = Reader { b, result: 0 };
    reader.header(root);
    reader.declarations(root, None);
    facade(b, root);
}

/// Java sees the functions and properties of a file as members of a class. Without a
/// `JvmName` its name comes from the file.
fn facade(b: &mut Builder<'_>, root: Node<'_>) {
    let members = b.facts.scopes[0].members.clone();
    let functions = members.iter().map(|&m| b.facts.members[m].clone());
    let functions: Vec<_> = functions.filter(|m| m.kind == "method").collect();
    if functions.is_empty() {
        return;
    }
    let names = children(root)
        .into_iter()
        .filter(|n| n.kind() == "file_annotation");
    let name = names
        .filter_map(|n| b.text(n).split_once("JvmName(\""))
        .next();
    let name = name
        .and_then(|(_, n)| n.split('"').next())
        .unwrap_or_default();
    let number = b.facts.types.len();
    b.facts.types.push(Type {
        name: name.to_owned(),
        kind: "facade".into(),
        ..Type::default()
    });
    for mut member in functions {
        if member.receiver != 0 {
            let ty = std::mem::take(&mut member.receiver);
            member.parameters.insert(
                0,
                Parameter {
                    ty,
                    ..Parameter::default()
                },
            );
        }
        member.marks.push("static".into());
        b.declare(member, Some(number));
    }
}

fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "user_type"
            | "nullable_type"
            | "function_type"
            | "parenthesized_type"
            | "not_nullable_type"
            | "type_identifier"
    )
}

/// All children, also keywords and punctuation.
fn tokens<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.children(&mut node.walk()).collect()
}

fn plain(name: &str) -> &str {
    name.trim_matches('`')
}

/// Parts of a function or property declaration.
#[derive(Default)]
struct Parts<'t> {
    receiver: Option<Node<'t>>,
    name: Option<Node<'t>>,
    result: Option<Node<'t>>,
}

fn parts(node: Node<'_>) -> Parts<'_> {
    let mut found = Parts::default();
    let mut last = None;
    for part in tokens(node) {
        match part.kind() {
            "." if found.name.is_none() => found.receiver = last,
            "simple_identifier" | "variable_declaration" if found.name.is_none() => {
                found.name = Some(part)
            }
            "=" | "function_body" => break,
            kind if is_type(kind) => {
                last = Some(part);
                if found.name.is_some() {
                    found.result = last;
                }
            }
            _ => {}
        }
    }
    found
}

impl<'s> Reader<'_, 's> {
    fn header(&mut self, root: Node<'_>) {
        for node in children(root) {
            match node.kind() {
                "package_header" => {
                    let name = child(node, "identifier").map(|n| self.dotted(n));
                    self.b.facts.scopes[0].package = name;
                }
                "import_list" => {
                    for import in children(node) {
                        self.import(import);
                    }
                }
                "import_header" => self.import(node),
                "file_annotation" => self.annotation(node),
                _ => {}
            }
        }
    }

    fn dotted(&self, node: Node<'_>) -> String {
        let names = children(node).into_iter();
        let names: Vec<_> = names.map(|n| plain(self.b.text(n))).collect();
        names.join(".")
    }

    fn import(&mut self, node: Node<'_>) {
        let Some(identifier) = child(node, "identifier") else {
            return;
        };
        let path = self.dotted(identifier);
        let name = path.rsplit('.').next().unwrap_or_default().to_owned();
        let row = self.b.row(Op::Import, &path, vec![0]);
        let written = children(identifier).last().map_or("", |n| self.b.text(*n));
        self.b.site(node, "import", written, row);
        let alias = child(node, "import_alias").and_then(|n| child(n, "type_identifier"));
        let name = match alias {
            _ if child(node, "wildcard_import").is_some() => String::new(),
            Some(alias) => plain(self.b.text(alias)).to_owned(),
            None => name,
        };
        self.b.facts.scopes[0].imports.push(Import {
            name,
            path,
            ..Import::default()
        });
    }

    // Types

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" => {
                let name = plain(self.b.text(node));
                self.b.row(Op::Type, name, vec![self.b.scope])
            }
            "user_type" => {
                let (mut path, mut arguments) = (Vec::new(), Vec::new());
                for part in children(node) {
                    match part.kind() {
                        "type_identifier" => path.push(plain(self.b.text(part))),
                        "type_arguments" => arguments = self.arguments_of_type(part),
                        _ => {}
                    }
                }
                let mut at = vec![self.b.scope];
                at.extend(arguments);
                let row = self.b.row(Op::Type, &path.join("."), at);
                let names = children(node).into_iter();
                let names = names.filter(|n| n.kind() == "type_identifier");
                for (part, name) in names.enumerate() {
                    let own = if part + 1 == path.len() {
                        row
                    } else {
                        let path = path[..=part].join(".");
                        self.b.row(Op::Type, &path, vec![self.b.scope])
                    };
                    self.b.site(name, "type", self.b.text(name), own);
                }
                row
            }
            "function_type" => {
                let (mut receiver, mut result, mut parameters) = (0, 0, None);
                for part in children(node) {
                    match part.kind() {
                        "function_type_parameters" => {
                            let list = children(part).into_iter();
                            let list = list.filter_map(|n| match n.kind() {
                                "parameter" => children(n).last().copied(),
                                kind if is_type(kind) => Some(n),
                                _ => None,
                            });
                            let list: Vec<_> = list.map(|n| self.ty(n)).collect();
                            parameters = Some(list);
                        }
                        kind if is_type(kind) && parameters.is_none() => receiver = self.ty(part),
                        kind if is_type(kind) => result = self.ty(part),
                        _ => {}
                    }
                }
                let mut at = vec![receiver, result];
                at.extend(parameters.into_iter().flatten());
                self.b.row(Op::Function, "", at)
            }
            "nullable_type" | "parenthesized_type" | "not_nullable_type" => {
                let inner = children(node).into_iter().find(|n| is_type(n.kind()));
                inner.map_or(0, |n| self.ty(n))
            }
            _ => 0,
        }
    }

    fn arguments_of_type(&mut self, node: Node<'_>) -> Vec<usize> {
        let mut rows = Vec::new();
        for projection in children(node) {
            let inner = children(projection).into_iter().find(|n| is_type(n.kind()));
            rows.push(inner.map_or(0, |n| self.ty(n)));
        }
        rows
    }

    /// Type of a library, by its full name.
    fn known(&mut self, name: &str) -> usize {
        self.b.named(name, vec![])
    }

    fn unit(&mut self) -> usize {
        self.known("kotlin.Unit")
    }

    fn generics(&mut self, node: Node<'_>) {
        let scope = self.b.scope;
        let parameters = child(node, "type_parameters").map(children);
        for parameter in parameters.iter().flatten() {
            let Some(name) = child(*parameter, "type_identifier") else {
                continue;
            };
            let name = self.b.text(name).to_owned();
            let at = self.b.facts.scopes[scope].generics.len();
            self.b.facts.scopes[scope].generics.push((name, vec![]));
            let bound = children(*parameter).into_iter().skip(1);
            let bound = bound.filter(|n| is_type(n.kind()) && n.kind() != "type_identifier");
            let bound: Vec<_> = bound.map(|n| self.ty(n)).collect();
            self.b.facts.scopes[scope].generics[at].1 = bound;
        }
        for constraint in child(node, "type_constraints")
            .map(children)
            .iter()
            .flatten()
        {
            if let [name, .., bound] = children(*constraint)[..] {
                let (name, bound) = (self.b.text(name).to_owned(), self.ty(bound));
                let mut own = self.b.facts.scopes[scope].generics.iter_mut();
                if let Some(entry) = own.find(|g| g.0 == name) {
                    entry.1.push(bound);
                }
            }
        }
    }

    // Declarations

    fn marks(&mut self, node: Node<'_>) -> Vec<String> {
        let mut marks = Vec::new();
        for modifier in child(node, "modifiers").map(children).iter().flatten() {
            if modifier.kind() == "annotation" {
                self.annotation(*modifier);
                let text = self.b.text(*modifier);
                if text.starts_with("@Deprecated") && text.contains("HIDDEN") {
                    marks.push("hidden".into());
                }
            } else {
                marks.push(self.b.text(*modifier).to_owned());
            }
        }
        marks
    }

    fn annotation(&mut self, node: Node<'_>) {
        for part in children(node) {
            let ty = match part.kind() {
                "user_type" => part,
                "constructor_invocation" => {
                    if let Some(list) = child(part, "value_arguments") {
                        self.all(list);
                    }
                    let Some(ty) = child(part, "user_type") else {
                        continue;
                    };
                    ty
                }
                _ => continue,
            };
            let row = self.ty(ty);
            let name = children(ty)
                .into_iter()
                .rfind(|n| n.kind() == "type_identifier");
            if let Some(name) = name {
                self.b.site(node, "mark", self.b.text(name), row);
            }
        }
    }

    /// Declarations of a file or a class body, in order.
    fn declarations(&mut self, body: Node<'_>, owner: Option<usize>) {
        let list = children(body);
        for (at, node) in list.iter().enumerate() {
            let next = |step: usize| list.get(at + step).copied();
            match node.kind() {
                "property_declaration" => {
                    let accessors: Vec<_> = (1..3)
                        .map_while(next)
                        .take_while(|n| matches!(n.kind(), "getter" | "setter"))
                        .collect();
                    self.property(*node, owner, &accessors);
                }
                "enum_entry" => {
                    if let (Some(name), Some(owner)) = (child(*node, "simple_identifier"), owner) {
                        let own = self.b.facts.types[owner].name.clone();
                        let result = self.b.row(Op::Type, &own, vec![self.b.scope]);
                        let member = Member {
                            name: plain(self.b.text(name)).to_owned(),
                            kind: "field".into(),
                            place: self.b.place(name),
                            scope: self.b.scope,
                            result,
                            marks: vec!["static".into()],
                            ..Member::default()
                        };
                        self.b.declare(member, Some(owner));
                    }
                }
                "secondary_constructor" => self.constructor(*node, owner),
                "import_list" | "package_header" | "getter" | "setter" => {}
                "file_annotation" | "import_header" => {}
                _ => self.declaration(*node, owner),
            }
        }
    }

    fn declaration(&mut self, node: Node<'_>, owner: Option<usize>) {
        match node.kind() {
            "class_declaration" | "object_declaration" | "companion_object" => self.class(node),
            "type_alias" => self.alias(node),
            "function_declaration" => self.function(node, owner),
            // Read with the parameters of the constructor.
            "anonymous_initializer" => {}
            _ => {
                self.expression(node, 0);
            }
        }
    }

    fn alias(&mut self, node: Node<'_>) {
        let header = self.b.open();
        let parts = children(node);
        let Some(name) = parts.iter().find(|n| n.kind() == "type_identifier") else {
            return;
        };
        let mut target = 0;
        self.b.within(header, |b| {
            let mut reader = Reader { b, result: 0 };
            reader.generics(node);
            target = parts.last().map_or(0, |n| reader.ty(*n));
        });
        let ty = Type {
            name: plain(self.b.text(*name)).to_owned(),
            kind: "alias".into(),
            place: self.b.declared(node, Some(*name)),
            supers: vec![target],
            ..Type::default()
        };
        self.b.define(ty, header);
    }

    fn class(&mut self, node: Node<'_>) {
        let mut marks = self.marks(node);
        let companion = node.kind() == "companion_object";
        let kind = if node.kind() != "class_declaration" {
            "object"
        } else if has(node, "interface") {
            "interface"
        } else if has(node, "enum") {
            "enum"
        } else if marks.iter().any(|m| m == "annotation") {
            "annotation"
        } else {
            "class"
        };
        let name = child(node, "type_identifier").map(|n| plain(self.b.text(n)));
        let name = match name {
            Some(name) => name,
            None if companion => "Companion",
            None => return,
        };
        if companion {
            marks.push("companion".into());
        }
        if !marks.iter().any(|m| m == "inner") {
            marks.push("static".into());
        }
        self.body(node, name, kind, marks);
    }

    /// Header and body of a class or object. Returns the scope of the body.
    fn body(&mut self, node: Node<'_>, name: &str, kind: &str, marks: Vec<String>) -> usize {
        let header = self.b.open();
        let mut supers = Vec::new();
        let mut late = Vec::new();
        self.b.within(header, |b| {
            let mut reader = Reader { b, result: 0 };
            reader.generics(node);
            for specifier in children(node) {
                if specifier.kind() != "delegation_specifier" {
                    continue;
                }
                let mut inner = children(specifier).into_iter().next();
                if let Some(call) = inner.filter(|n| n.kind() != "user_type") {
                    late.push(call);
                    inner = child(call, "user_type");
                }
                let Some(ty) = inner else { continue };
                let row = reader.ty(ty);
                let mut names = children(ty)
                    .into_iter()
                    .filter(|n| n.kind() == "type_identifier");
                if let (Some(name), None) = (names.next(), names.next()) {
                    reader.b.site(name, "type", reader.b.text(name), row);
                }
                supers.push(row);
            }
        });
        if kind == "enum" {
            let own = self.b.row(Op::Type, name, vec![self.b.scope]);
            supers.push(self.b.named("java.lang.Enum", vec![own]));
        } else if kind == "annotation" {
            supers.push(self.known("java.lang.annotation.Annotation"));
        }
        let ty = Type {
            name: name.to_owned(),
            kind: kind.to_owned(),
            place: self.b.declared(node, child(node, "type_identifier")),
            supers,
            marks,
            ..Type::default()
        };
        let (number, scope) = self.b.define(ty, header);
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result: 0 };
            if kind == "enum" {
                reader.enumeration(name, number, scope);
            }
            let secondary = |n: Node<'_>| child(n, "secondary_constructor").is_some();
            let body = children(node)
                .into_iter()
                .find(|n| matches!(n.kind(), "class_body" | "enum_class_body"));
            let primary = child(node, "primary_constructor");
            let implicit = matches!(kind, "class" | "annotation") && !body.is_some_and(secondary);
            reader.b.block(|b| {
                let mut reader = Reader { b, result: 0 };
                if primary.is_some() || implicit {
                    reader.primary(primary, name, number, scope);
                }
                // Arguments of the superclass and delegates see the parameters.
                for call in late {
                    if let Some(list) = child(call, "value_arguments") {
                        reader.superclass(list, call);
                    } else if let Some(value) = children(call).get(1) {
                        reader.expression(*value, 0);
                    }
                }
                // Initializers see them too, but methods do not.
                if let Some(body) = body {
                    reader.initializers(body);
                }
            });
            if let Some(body) = body {
                reader.declarations(body, Some(number));
            }
        });
        scope
    }

    fn superclass(&mut self, list: Node<'_>, call: Node<'_>) {
        let ty = child(call, "user_type").map_or(0, |n| self.ty(n));
        let row = self.b.reserve();
        let mut at = vec![self.b.scope, ty, 0];
        at.extend(self.arguments(&[list], row));
        self.b.fill(row, Op::New, "", at);
    }

    /// Property values and `init` blocks of a class, which see the parameters of the
    /// primary constructor. `declarations` skips them.
    fn initializers(&mut self, body: Node<'_>) {
        for node in children(body) {
            if node.kind() == "anonymous_initializer" {
                self.b.block(|b| Reader { b, result: 0 }.all(node));
            }
        }
    }

    fn enumeration(&mut self, name: &str, number: usize, scope: usize) {
        let own = self.b.row(Op::Type, name, vec![scope]);
        let list = self.b.row(Op::Array, "", vec![own]);
        let text = self.known("java.lang.String");
        let entries = self.b.named("java.util.List", vec![own]);
        let argument = Parameter {
            name: "value".into(),
            ty: text,
            optional: false,
        };
        for (name, kind, result, parameters) in [
            ("values", "method", list, vec![]),
            ("valueOf", "method", own, vec![argument]),
            ("entries", "field", entries, vec![]),
        ] {
            let member = Member {
                name: name.into(),
                kind: kind.into(),
                scope,
                parameters,
                result,
                marks: vec!["static".into()],
                ..Member::default()
            };
            self.b.declare(member, Some(number));
        }
    }

    fn primary(&mut self, node: Option<Node<'_>>, name: &str, owner: usize, scope: usize) {
        let mut parameters = Vec::new();
        let mut marks = Vec::new();
        for parameter in node.map(children).iter().flatten() {
            if parameter.kind() != "class_parameter" {
                continue;
            }
            let own = self.marks(*parameter);
            let Some(name) = child(*parameter, "simple_identifier") else {
                continue;
            };
            let parts = children(*parameter);
            let ty = parts.iter().find(|n| is_type(n.kind()));
            let mut ty = ty.map_or(0, |n| self.ty(*n));
            let name = plain(self.b.text(name));
            if own.iter().any(|m| m == "vararg") {
                ty = self.b.row(Op::Array, "", vec![ty]);
                marks.extend(["variadic".to_owned(), format!("vararg {name}")]);
            }
            let optional = has(*parameter, "=");
            if let (true, Some(value)) = (optional, parts.last()) {
                self.expression(*value, ty);
            }
            if child(*parameter, "binding_pattern_kind").is_some() {
                let member = Member {
                    name: name.to_owned(),
                    kind: "field".into(),
                    place: self.b.place(*parameter),
                    scope,
                    result: ty,
                    marks: own,
                    ..Member::default()
                };
                self.b.declare(member, Some(owner));
            }
            self.b.local(name, ty);
            parameters.push(Parameter {
                name: name.to_owned(),
                ty,
                optional,
            });
        }
        if let Some(node) = node {
            marks.extend(self.marks(node));
        }
        let member = Member {
            name: name.to_owned(),
            kind: "new".into(),
            scope,
            parameters,
            marks,
            ..Member::default()
        };
        self.b.declare(member, Some(owner));
    }

    fn constructor(&mut self, node: Node<'_>, owner: Option<usize>) {
        let mut marks = self.marks(node);
        let scope = self.b.open();
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result: 0 };
            let list = child(node, "function_value_parameters");
            let parameters = list.map_or(vec![], |n| reader.parameters(n, &mut marks));
            if let Some(owner) = owner {
                let member = Member {
                    name: reader.b.facts.types[owner].name.clone(),
                    kind: "new".into(),
                    place: reader.b.place(node),
                    scope,
                    parameters,
                    marks,
                    ..Member::default()
                };
                reader.b.declare(member, Some(owner));
            }
            for part in children(node) {
                match part.kind() {
                    "constructor_delegation_call" => {
                        if let Some(list) = child(part, "value_arguments") {
                            reader.all(list);
                        }
                    }
                    "statements" => {
                        reader.all(part);
                    }
                    _ => {}
                }
            }
        });
    }

    fn parameters(&mut self, list: Node<'_>, marks: &mut Vec<String>) -> Vec<Parameter> {
        let mut all: Vec<Parameter> = Vec::new();
        let (mut variadic, mut value) = (false, false);
        for part in tokens(list) {
            match part.kind() {
                "parameter_modifiers" => {
                    variadic = self.b.text(part).contains("vararg");
                    for mark in children(part)
                        .into_iter()
                        .filter(|n| n.kind() == "annotation")
                    {
                        self.annotation(mark);
                    }
                }
                "parameter" => {
                    let inner = children(part);
                    let name = inner.first().map_or("", |n| plain(self.b.text(*n)));
                    let ty = inner.iter().skip(1).find(|n| is_type(n.kind()));
                    let mut ty = ty.map_or(0, |n| self.ty(*n));
                    if std::mem::take(&mut variadic) {
                        ty = self.b.row(Op::Array, "", vec![ty]);
                        marks.extend(["variadic".to_owned(), format!("vararg {name}")]);
                    }
                    self.b.local(name, ty);
                    all.push(Parameter {
                        name: name.to_owned(),
                        ty,
                        optional: false,
                    });
                }
                "=" => value = true,
                // `null` is not a named node.
                _ if value && part.kind() != "," => {
                    value = false;
                    let ty = all.last_mut().map_or(0, |last| {
                        last.optional = true;
                        last.ty
                    });
                    self.expression(part, ty);
                }
                _ => {}
            }
        }
        all
    }

    fn function(&mut self, node: Node<'_>, owner: Option<usize>) {
        let mut marks = self.marks(node);
        let found = parts(node);
        let Some(name) = found.name else {
            return;
        };
        let body = child(node, "function_body");
        if body.is_none() {
            marks.push("abstract".into());
        }
        let scope = self.b.open();
        // The result can depend on the body, which is read later.
        let inferred = self.b.reserve();
        let mut member = Member {
            name: plain(self.b.text(name)).to_owned(),
            kind: "method".into(),
            place: self.b.declared(node, Some(name)),
            scope,
            ..Member::default()
        };
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result: 0 };
            reader.generics(node);
            member.receiver = found.receiver.map_or(0, |n| reader.ty(n));
            reader.b.facts.scopes[scope].receiver = member.receiver;
            let list = child(node, "function_value_parameters");
            member.parameters = list.map_or(vec![], |n| reader.parameters(n, &mut marks));
            let declared = found.result.map(|n| reader.ty(n));
            let block = body.is_none_or(|n| !has(n, "="));
            let unit = reader.unit();
            member.result = declared.unwrap_or(if block { unit } else { inferred });
            reader.result = if declared.is_some() || block {
                member.result
            } else {
                0
            };
            if let Some(body) = body {
                let value = if block {
                    reader.all(body)
                } else {
                    children(body)
                        .first()
                        .map_or(0, |n| reader.expression(*n, declared.unwrap_or(0)))
                };
                reader.b.fill(inferred, Op::Either, "", vec![value]);
            }
        });
        member.marks = marks;
        self.b.declare(member, owner);
    }

    fn property(&mut self, node: Node<'_>, owner: Option<usize>, accessors: &[Node<'_>]) {
        let marks = self.marks(node);
        let found = parts(node);
        let Some(variable) = found.name else {
            // Destructuring at the top of a script.
            self.expression(node, 0);
            return;
        };
        let scope = self.b.open();
        let mut inner = children(node);
        inner.extend(accessors);
        let inferred = self.b.reserve();
        let mut result = 0;
        let mut receiver = 0;
        let name = child(variable, "simple_identifier").unwrap_or(variable);
        let name = plain(self.b.text(name));
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result: 0 };
            reader.generics(node);
            receiver = found.receiver.map_or(0, |n| reader.ty(n));
            reader.b.facts.scopes[scope].receiver = receiver;
            let declared = children(variable).into_iter().find(|n| is_type(n.kind()));
            let declared = declared.map_or(0, |n| reader.ty(n));
            // Values of properties see the parameters of the constructor.
            if let Some(owner) = owner {
                reader.constructed(owner);
            }
            let mut value = 0;
            for part in inner {
                match part.kind() {
                    "getter" | "setter" => {
                        reader
                            .b
                            .local("field", if declared == 0 { value } else { declared });
                        let own = reader.accessor(part, declared);
                        if value == 0 && part.kind() == "getter" {
                            value = own;
                        }
                    }
                    "property_delegate" => {
                        let delegate = children(part)
                            .first()
                            .map_or(0, |n| reader.expression(*n, 0));
                        value = reader.b.row(Op::Component, "by", vec![delegate]);
                    }
                    "modifiers"
                    | "binding_pattern_kind"
                    | "variable_declaration"
                    | "type_parameters"
                    | "type_constraints" => {}
                    kind if is_type(kind) => {}
                    _ => value = reader.expression(part, declared),
                }
            }
            reader.b.fill(inferred, Op::Either, "", vec![value]);
            result = if declared == 0 { inferred } else { declared };
        });
        let member = Member {
            name: name.to_owned(),
            kind: "field".into(),
            place: self.b.declared(node, Some(variable)),
            scope,
            result,
            receiver,
            marks,
            ..Member::default()
        };
        self.b.declare(member, owner);
    }

    /// Local names for the parameters of the primary constructor.
    fn constructed(&mut self, owner: usize) {
        let members = self.b.facts.types[owner].members.iter();
        let first = members
            .map(|&m| &self.b.facts.members[m])
            .find(|m| m.kind == "new");
        for parameter in first.map(|m| m.parameters.clone()).unwrap_or_default() {
            self.b.local(&parameter.name, parameter.ty);
        }
    }

    fn accessor(&mut self, node: Node<'_>, ty: usize) -> usize {
        self.b.block(|b| {
            let mut reader = Reader { b, result: ty };
            if let Some(parameter) = child(node, "parameter_with_optional_type") {
                if let Some(name) = child(parameter, "simple_identifier") {
                    reader.b.local(plain(reader.b.text(name)), ty);
                }
            }
            let Some(body) = child(node, "function_body") else {
                return 0;
            };
            if has(body, "=") {
                children(body)
                    .first()
                    .map_or(0, |n| reader.expression(*n, ty))
            } else {
                reader.all(body);
                0
            }
        })
    }

    // Statements

    /// Visit all children. Returns the last value.
    fn all(&mut self, node: Node<'_>) -> usize {
        let mut last = 0;
        for inner in children(node) {
            last = self.expression(inner, 0);
        }
        last
    }

    /// A body whose last value is wanted, with its own local names.
    fn result_of(&mut self, node: Node<'_>, expected: usize) -> usize {
        let result = self.result;
        self.b.block(|b| {
            let mut reader = Reader { b, result };
            reader.last(node, expected)
        })
    }

    fn last(&mut self, node: Node<'_>, expected: usize) -> usize {
        let list = children(node);
        let mut value = 0;
        for (at, inner) in list.iter().enumerate() {
            let expected = if at + 1 == list.len() { expected } else { 0 };
            value = if inner.kind() == "statements" {
                self.last(*inner, expected)
            } else {
                self.expression(*inner, expected)
            };
        }
        value
    }

    fn scoped<T>(&mut self, run: impl FnOnce(&mut Reader<'_, 's>) -> T) -> T {
        let (known, scope) = (self.b.env.len(), self.b.scope);
        let value = run(self);
        self.b.env.truncate(known);
        self.b.scope = scope;
        value
    }

    /// Declare the names of a `val`, a loop or a lambda parameter.
    fn bind(&mut self, node: Node<'_>, value: usize) {
        if node.kind() == "multi_variable_declaration" {
            for (at, part) in children(node).into_iter().enumerate() {
                let own = self.b.row(Op::Component, &at.to_string(), vec![value]);
                self.bind(part, own);
            }
            return;
        }
        let ty = children(node).into_iter().find(|n| is_type(n.kind()));
        let row = ty.map_or(value, |n| self.ty(n));
        let name = if node.kind() == "simple_identifier" {
            Some(node)
        } else {
            child(node, "simple_identifier")
        };
        if let Some(name) = name {
            self.b.local(plain(self.b.text(name)), row);
        }
    }

    /// Types that names have where a condition holds or does not hold.
    fn narrow(&mut self, condition: Node<'_>, holds: bool) {
        let inner = children(condition);
        match condition.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = inner.first() {
                    self.narrow(*inner, holds);
                }
            }
            "prefix_expression" if has(condition, "!") => {
                if let Some(inner) = inner.first() {
                    self.narrow(*inner, !holds);
                }
            }
            "conjunction_expression" if holds => inner.iter().for_each(|n| self.narrow(*n, true)),
            "disjunction_expression" if !holds => inner.iter().for_each(|n| self.narrow(*n, false)),
            "check_expression" if has(condition, "is") == holds => {
                if let [name, .., ty] = inner[..] {
                    self.cast(name, ty);
                }
            }
            _ => {}
        }
    }

    fn cast(&mut self, name: Node<'_>, ty: Node<'_>) {
        if name.kind() == "simple_identifier" && is_type(ty.kind()) {
            let name = plain(self.b.text(name));
            let (own, old) = (self.ty(ty), self.b.value(name));
            let row = self.b.row(Op::All, "", vec![own, old]);
            self.b.local(name, row);
        } else if self.b.text(name) == "this" && is_type(ty.kind()) {
            // The rest of the block has the type as its receiver.
            let old = self.b.row(Op::This, "", vec![self.b.scope]);
            let own = self.ty(ty);
            let row = self.b.row(Op::All, "", vec![own, old]);
            self.b.scope = self.b.open();
            self.b.facts.scopes[self.b.scope].receiver = row;
        }
    }

    // Expressions

    fn primitive(&mut self, name: &str) -> usize {
        self.b.row(Op::Primitive, name, vec![])
    }

    fn expression(&mut self, node: Node<'_>, expected: usize) -> usize {
        match node.kind() {
            "simple_identifier" => {
                let text = self.b.text(node);
                let row = self.b.value(plain(text));
                // An object is also a value.
                if text.starts_with(char::is_uppercase) {
                    self.b.site(node, "type", text, row);
                }
                row
            }
            "integer_literal" | "hex_literal" | "bin_literal" => self.primitive("int"),
            "long_literal" => self.primitive("long"),
            "unsigned_literal" => self.known("kotlin.UInt"),
            "real_literal" => {
                let float = self.b.text(node).ends_with(['f', 'F']);
                self.primitive(if float { "float" } else { "double" })
            }
            "boolean_literal" => self.primitive("boolean"),
            "character_literal" => self.primitive("char"),
            "null" => self.primitive("null"),
            "string_literal" => {
                for part in children(node) {
                    if part.kind() == "interpolated_expression" {
                        self.all(part);
                    }
                }
                self.known("java.lang.String")
            }
            "this_expression" => {
                let label = child(node, "type_identifier").map_or("", |n| plain(self.b.text(n)));
                self.b.row(Op::This, label, vec![self.b.scope])
            }
            "super_expression" => {
                let base = child(node, "user_type").map_or("", |n| self.b.text(n));
                self.b.row(Op::Super, base, vec![self.b.scope])
            }
            "parenthesized_expression" => children(node)
                .first()
                .map_or(0, |n| self.expression(*n, expected)),
            "call_expression" => self.call(node, expected),
            "navigation_expression" => self.navigation(node, expected),
            "callable_reference" => self.reference(node, expected),
            "indexing_expression" => {
                let parts = children(node);
                let value = parts.first().map_or(0, |n| self.expression(*n, 0));
                self.index(value, &parts[1..])
            }
            "lambda_literal" => self.lambda(node, expected),
            "annotated_lambda" => {
                child(node, "lambda_literal").map_or(0, |n| self.lambda(n, expected))
            }
            "anonymous_function" => self.anonymous(node),
            "object_literal" => {
                let scope = self.body(node, "", "class", vec![]);
                self.b.row(Op::This, "", vec![scope])
            }
            "as_expression" => {
                let parts = children(node);
                let ty = parts.last().map_or(0, |n| self.ty(*n));
                if let Some(value) = parts.first() {
                    self.expression(*value, ty);
                }
                ty
            }
            "check_expression"
            | "comparison_expression"
            | "equality_expression"
            | "in_expression" => {
                for inner in children(node).into_iter().filter(|n| !is_type(n.kind())) {
                    self.expression(inner, 0);
                }
                self.primitive("boolean")
            }
            "conjunction_expression" | "disjunction_expression" => self.scoped(|r| {
                let holds = node.kind() == "conjunction_expression";
                for inner in children(node) {
                    r.expression(inner, 0);
                    r.narrow(inner, holds);
                }
                r.primitive("boolean")
            }),
            "additive_expression" | "multiplicative_expression" => {
                let sides: Vec<_> = children(node)
                    .iter()
                    .map(|n| self.expression(*n, 0))
                    .collect();
                let mut inner = tokens(node).into_iter().filter(|n| !n.is_named());
                let name = inner.next().map_or("", |n| self.b.text(n));
                self.b.row(Op::Operator, name, sides)
            }
            "prefix_expression" | "postfix_expression" => {
                let parts = children(node);
                let value = parts
                    .iter()
                    .rfind(|n| n.kind() != "label" && n.kind() != "annotation");
                let value = value.map_or(0, |n| self.expression(*n, expected));
                if has(node, "!") && node.kind() == "prefix_expression" {
                    return self.primitive("boolean");
                }
                value
            }
            "infix_expression" => {
                if let [left, name, right] = children(node)[..] {
                    let row = self.b.reserve();
                    let receiver = self.expression(left, 0);
                    let slot = self.b.row(Op::Slot, "0", vec![row]);
                    let argument = self.expression(right, slot);
                    let at = vec![self.b.scope, receiver, expected, 0, argument];
                    self.b.fill(row, Op::Call, plain(self.b.text(name)), at);
                    return row;
                }
                self.all(node);
                0
            }
            "range_expression" => {
                self.all(node);
                self.known("kotlin.ranges.IntRange")
            }
            "elvis_expression" => {
                let sides = children(node);
                let sides: Vec<_> = sides
                    .iter()
                    .map(|n| self.expression(*n, expected))
                    .collect();
                self.b.row(Op::Either, "", sides)
            }
            "if_expression" => self.condition(node, expected),
            "when_expression" => self.when(node, expected),
            "try_expression" => {
                let mut values = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "statements" => values.push(self.result_of(part, expected)),
                        "catch_block" => self.scoped(|r| {
                            let parts = children(part);
                            let ty = parts.iter().find(|n| is_type(n.kind()));
                            let ty = ty.map_or(0, |n| r.ty(*n));
                            if let Some(name) = child(part, "simple_identifier") {
                                r.b.local(plain(r.b.text(name)), ty);
                            }
                            if let Some(body) = child(part, "statements") {
                                values.push(r.result_of(body, expected));
                            }
                        }),
                        _ => {
                            self.scoped(|r| r.all(part));
                        }
                    }
                }
                self.b.row(Op::Either, "", values)
            }
            "jump_expression" => {
                let own = child(node, "label").is_none() && has(node, "return");
                let expected = if own { self.result } else { 0 };
                for value in children(node).into_iter().filter(|n| n.kind() != "label") {
                    self.expression(value, expected);
                }
                // It has no value, like `null` in a choice of types.
                self.primitive("null")
            }
            "assignment" => {
                let parts = children(node);
                if let [left, .., right] = parts[..] {
                    let target = self.assignable(left);
                    self.expression(right, target);
                }
                self.unit()
            }
            "property_declaration" => {
                self.marks(node);
                let variable = children(node).into_iter().find(|n| {
                    matches!(
                        n.kind(),
                        "variable_declaration" | "multi_variable_declaration"
                    )
                });
                let ty = variable.and_then(|v| children(v).into_iter().find(|n| is_type(n.kind())));
                let ty = ty.map_or(0, |n| self.ty(n));
                let mut value = 0;
                for part in children(node) {
                    match part.kind() {
                        "modifiers"
                        | "binding_pattern_kind"
                        | "variable_declaration"
                        | "multi_variable_declaration"
                        | "getter"
                        | "setter" => {}
                        kind if is_type(kind) => {}
                        "property_delegate" => {
                            let inner =
                                children(part).first().map_or(0, |n| self.expression(*n, 0));
                            value = self.b.row(Op::Component, "by", vec![inner]);
                        }
                        _ => value = self.expression(part, ty),
                    }
                }
                if let Some(variable) = variable {
                    self.bind(variable, value);
                }
                self.unit()
            }
            "for_statement" => {
                self.scoped(|r| {
                    let parts = children(node);
                    let at = parts
                        .iter()
                        .position(|n| n.kind().ends_with("variable_declaration"));
                    let at = at.unwrap_or(0);
                    let value = parts.get(at + 1).map_or(0, |n| r.expression(*n, 0));
                    let element = r.b.row(Op::Element, "", vec![value]);
                    if let Some(variable) = parts.get(at) {
                        r.bind(*variable, element);
                    }
                    for body in parts.iter().skip(at + 2) {
                        r.all(*body);
                    }
                });
                self.unit()
            }
            "while_statement" | "do_while_statement" => {
                self.scoped(|r| {
                    for part in children(node) {
                        r.expression(part, 0);
                        r.narrow(part, true);
                    }
                });
                self.unit()
            }
            "function_declaration" => {
                self.function(node, None);
                self.unit()
            }
            "class_declaration" | "object_declaration" | "type_alias" => {
                self.declaration(node, None);
                self.unit()
            }
            "control_structure_body" => self.result_of(node, expected),
            "value_argument" => {
                let value = children(node).last().copied();
                value.map_or(0, |n| self.expression(n, expected))
            }
            "annotation" => {
                self.annotation(node);
                0
            }
            "import_header" | "package_header" | "label" | "modifiers" | "file_annotation" => 0,
            kind if is_type(kind) => 0,
            _ => self.all(node),
        }
    }

    fn condition(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = tokens(node);
        let condition = parts
            .iter()
            .find(|n| n.is_named() && !n.kind().ends_with("comment"));
        let Some(condition) = condition
            .copied()
            .filter(|n| n.kind() != "control_structure_body")
        else {
            return self.all(node);
        };
        let mut values = Vec::new();
        let mut otherwise = false;
        self.scoped(|r| {
            r.expression(condition, 0);
        });
        let mut leaves = false;
        for part in &parts {
            match part.kind() {
                "else" => otherwise = true,
                "control_structure_body" => {
                    if !otherwise {
                        let last = children(*part);
                        let last = last.last().map(|n| match n.kind() {
                            "statements" => children(*n).last().map_or("", |n| n.kind()),
                            kind => kind,
                        });
                        leaves = last == Some("jump_expression");
                    }
                    values.push(self.scoped(|r| {
                        r.narrow(condition, !otherwise);
                        r.result_of(*part, expected)
                    }));
                }
                _ => {}
            }
        }
        // `if (x !is Foo) return` leaves a `Foo`.
        if leaves && !otherwise {
            self.narrow(condition, false);
        }
        if otherwise {
            self.b.row(Op::Either, "", values)
        } else {
            self.unit()
        }
    }

    fn when(&mut self, node: Node<'_>, expected: usize) -> usize {
        self.scoped(|r| {
            let mut subject = None;
            if let Some(list) = child(node, "when_subject") {
                let parts = children(list);
                let value = parts.last().map_or(0, |n| r.expression(*n, 0));
                subject = parts.last().copied();
                if let Some(variable) = child(list, "variable_declaration") {
                    r.bind(variable, value);
                    subject = child(variable, "simple_identifier");
                }
            }
            let mut values = Vec::new();
            for entry in children(node) {
                if entry.kind() != "when_entry" {
                    continue;
                }
                r.scoped(|r| {
                    let parts = children(entry).into_iter();
                    let (tests, body): (Vec<_>, Vec<_>) =
                        parts.partition(|n| n.kind() == "when_condition");
                    // `is A if condition`, which `mend` writes as two conditions.
                    let whole = r.b.text(entry);
                    let guard = matches!(tests[..], [_, ref guard]
                        if whole[..guard.start_byte() - entry.start_byte()].trim_end().ends_with(" if"));
                    let single = tests.len() == 1 || guard;
                    for test in &tests {
                        for part in children(*test) {
                            match part.kind() {
                                "type_test" => {
                                    let ty = children(part).last().copied();
                                    let is = single && has(part, "is");
                                    if let (true, Some(name), Some(ty)) = (is, subject, ty) {
                                        r.cast(name, ty);
                                    }
                                }
                                "range_test" => {
                                    r.all(part);
                                }
                                _ => {
                                    r.expression(part, 0);
                                    if guard || subject.is_none() && single {
                                        r.narrow(part, true);
                                    }
                                }
                            }
                        }
                    }
                    for part in body {
                        values.push(r.result_of(part, expected));
                    }
                });
            }
            r.b.row(Op::Either, "", values)
        })
    }

    fn assignable(&mut self, node: Node<'_>) -> usize {
        if node.kind() != "directly_assignable_expression" {
            return self.expression(node, 0);
        }
        let parts = children(node);
        let Some(first) = parts.first() else {
            return 0;
        };
        let value = self.expression(*first, 0);
        match parts.get(1).map(|n| n.kind()) {
            Some("indexing_suffix") => {
                self.index(value, &parts[1..]);
                0
            }
            Some("navigation_suffix") => self.select(value, parts[1]),
            _ => value,
        }
    }

    fn index(&mut self, value: usize, suffixes: &[Node<'_>]) -> usize {
        let row = self.b.reserve();
        let mut at = vec![self.b.scope, value, 0, 0];
        for suffix in suffixes {
            at.extend(children(*suffix).iter().map(|n| self.expression(*n, 0)));
        }
        self.b.fill(row, Op::Call, "get", at);
        row
    }

    fn select(&mut self, value: usize, suffix: Node<'_>) -> usize {
        let name = children(suffix)
            .last()
            .map_or("", |n| plain(self.b.text(*n)));
        let row = self.b.row(Op::Field, name, vec![value, self.b.scope]);
        // A type inside of another one.
        if let (Some(at), true) = (
            children(suffix).last(),
            name.starts_with(char::is_uppercase),
        ) {
            self.b.site(*at, "type", self.b.text(*at), row);
        }
        row
    }

    /// Value of the part before a dot.
    fn receiver(&mut self, node: Node<'_>) -> usize {
        let row = self.expression(node, 0);
        let text = self.b.text(node);
        if node.kind() == "simple_identifier" && !text.starts_with(char::is_uppercase) {
            self.b.site(node, "type", text, row);
        }
        row
    }

    fn navigation(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let (Some(value), Some(suffix)) = (parts.first(), parts.get(1)) else {
            return self.all(node);
        };
        let owner = self.receiver(*value);
        if self.b.text(*suffix).starts_with("::") {
            let Some(name) = children(*suffix).last().copied() else {
                return self.b.row(Op::Class, "", vec![owner]);
            };
            return self.member(name, owner, expected);
        }
        self.select(owner, *suffix)
    }

    fn member(&mut self, name: Node<'_>, owner: usize, expected: usize) -> usize {
        let text = self.b.text(name);
        let row = self
            .b
            .row(Op::Method, plain(text), vec![self.b.scope, owner, expected]);
        self.b.site(name, "method", text, row);
        row
    }

    fn reference(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let name = parts.iter().rfind(|n| n.kind() == "simple_identifier");
        let Some(name) = name else {
            let ty = parts.first().map_or(0, |n| self.ty(*n));
            if let Some(name) = parts.first().filter(|n| n.kind() == "type_identifier") {
                self.b.site(*name, "type", self.b.text(*name), ty);
            }
            return self.b.row(Op::Class, "", vec![ty]);
        };
        let owner = parts.first().filter(|n| n.id() != name.id());
        let owner = owner.map_or(0, |n| match n.kind() {
            "type_identifier" => self.b.value(plain(self.b.text(*n))),
            kind if is_type(kind) => {
                let ty = self.ty(*n);
                self.b.row(Op::Class, "type", vec![ty])
            }
            _ => self.expression(*n, 0),
        });
        self.member(*name, owner, expected)
    }

    fn arguments(&mut self, lists: &[Node<'_>], call: usize) -> Vec<usize> {
        let mut rows: Vec<usize> = Vec::new();
        for list in lists {
            if list.kind() != "value_arguments" {
                let slot = self.b.row(Op::Slot, &rows.len().to_string(), vec![call]);
                let value = self.expression(*list, slot);
                rows.push(self.b.row(Op::Argument, "", vec![value]));
                continue;
            }
            for argument in children(*list) {
                let slot = self.b.row(Op::Slot, &rows.len().to_string(), vec![call]);
                // `null` is not a named node.
                let parts = tokens(argument);
                let Some(value) = parts.last() else { continue };
                let mut row = self.expression(*value, slot);
                if has(argument, "*") {
                    row = self.b.row(Op::Spread, "", vec![row]);
                }
                if has(argument, "=") {
                    let name = plain(self.b.text(parts[0]));
                    row = self.b.row(Op::Argument, name, vec![row]);
                }
                rows.push(row);
            }
        }
        rows
    }

    fn call(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let (Some(mut callee), Some(suffix)) = (parts.first().copied(), parts.get(1)) else {
            return self.all(node);
        };
        let (mut types, mut lists) = split(*suffix);
        // `f(x) { .. }` is one call, but two nodes and two sites.
        let mut sites = vec![node];
        if callee.kind() == "call_expression" && lists.iter().all(|n| n.kind() != "value_arguments")
        {
            let inner = children(callee);
            if let [target, suffix] = inner[..] {
                let (own, mut first) = split(suffix);
                if !first.is_empty() && first.iter().all(|n| n.kind() == "value_arguments") {
                    sites.push(callee);
                    first.append(&mut lists);
                    (types, lists, callee) = (own, first, target);
                }
            }
        }
        // `a to f<T>(x)` is read as `(a to f)<T>(x)`.
        if let ("infix_expression", [left, name, right]) = (callee.kind(), &children(callee)[..]) {
            if matches!(right.kind(), "simple_identifier" | "navigation_expression") {
                let row = self.b.reserve();
                let receiver = self.expression(*left, 0);
                let slot = self.b.row(Op::Slot, "0", vec![row]);
                let argument = self.invoke(*right, types, lists, &sites, slot);
                let at = vec![self.b.scope, receiver, expected, 0, argument];
                self.b.fill(row, Op::Call, plain(self.b.text(*name)), at);
                return row;
            }
        }
        self.invoke(callee, types, lists, &sites, expected)
    }

    fn invoke<'t>(
        &mut self,
        callee: Node<'t>,
        types: Vec<Node<'t>>,
        lists: Vec<Node<'t>>,
        sites: &[Node<'t>],
        expected: usize,
    ) -> usize {
        let row = self.b.reserve();
        let name = match callee.kind() {
            "simple_identifier" => Some(callee),
            "navigation_expression" => {
                let suffix = children(callee).get(1).copied();
                suffix.and_then(|n| child(n, "simple_identifier"))
            }
            _ => None,
        };
        let text = name.map_or("", |n| self.b.text(n));
        for site in sites {
            // The callee of another call names the site of an `invoke`.
            let text = if name.is_some() {
                text
            } else {
                self.b.last(callee)
            };
            self.b.site(*site, "call", text, row);
        }
        let types: Vec<_> = types
            .iter()
            .flat_map(|n| self.arguments_of_type(*n))
            .collect();
        let local =
            callee.kind() == "simple_identifier" && self.b.env.iter().any(|l| l.0 == plain(text));
        if name.is_none() || local {
            let value = self.expression(callee, 0);
            let mut at = vec![self.b.scope, value];
            at.extend(self.arguments(&lists, row));
            // A function can have the name of a variable.
            self.b
                .fill(row, Op::Apply, if local { plain(text) } else { "" }, at);
            return row;
        }
        let owner = match children(callee).first() {
            Some(value) if callee.kind() == "navigation_expression" => self.receiver(*value),
            _ => 0,
        };
        let mut at = vec![self.b.scope, owner, expected, types.len()];
        at.extend(types);
        at.extend(self.arguments(&lists, row));
        self.b.fill(row, Op::Call, plain(text), at);
        row
    }

    fn lambda(&mut self, node: Node<'_>, expected: usize) -> usize {
        let row = self.b.reserve();
        let scope = self.b.open();
        self.b.facts.scopes[scope].receiver = self.b.row(Op::Receiver, "", vec![expected]);
        let result = self.result;
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result };
            let list = child(node, "lambda_parameters");
            let mut parameters = Vec::new();
            for (at, parameter) in list.map(children).iter().flatten().enumerate() {
                let given = reader.b.row(Op::Parameter, &at.to_string(), vec![expected]);
                let ty = children(*parameter).into_iter().find(|n| is_type(n.kind()));
                let own = ty.map_or(given, |n| reader.ty(n));
                reader.bind(*parameter, own);
                parameters.push(own);
            }
            let shape = if list.is_none() && !has(node, "->") {
                let given = reader.b.row(Op::Parameter, "0", vec![expected]);
                reader.b.local("it", given);
                "implicit"
            } else {
                "value"
            };
            let value = child(node, "statements").map(|n| reader.last(n, 0));
            let unit = reader.unit();
            let mut at = vec![value.unwrap_or(unit), expected, parameters.len()];
            at.extend(parameters);
            reader.b.fill(row, Op::Lambda, shape, at);
        });
        row
    }

    fn anonymous(&mut self, node: Node<'_>) -> usize {
        let scope = self.b.open();
        let mut row = 0;
        self.b.within(scope, |b| {
            let mut reader = Reader { b, result: 0 };
            let list = child(node, "function_value_parameters");
            let list = list.map_or(vec![], |n| reader.parameters(n, &mut vec![]));
            let parameters: Vec<_> = list.iter().map(|p| p.ty).collect();
            let ty = children(node).into_iter().rfind(|n| is_type(n.kind()));
            let mut result = ty.map_or(0, |n| reader.ty(n));
            reader.result = result;
            if let Some(body) = child(node, "function_body") {
                let value = reader.all(body);
                if result == 0 {
                    result = if has(body, "=") { value } else { reader.unit() };
                }
            }
            let mut at = vec![result, 0, parameters.len()];
            at.extend(parameters);
            row = reader.b.row(Op::Lambda, "value", at);
        });
        row
    }
}

/// Type arguments and other arguments of a call.
fn split(suffix: Node<'_>) -> (Vec<Node<'_>>, Vec<Node<'_>>) {
    let own = children(suffix).into_iter();
    own.partition(|n| n.kind() == "type_arguments")
}
