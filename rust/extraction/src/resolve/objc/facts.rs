// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one Objective-C file for the resolver.
//!
//! `file["objc"]` holds:
//! - `classes`: bodies of interfaces, categories, implementations and protocols.
//!   `n` name, `k` kind, `l` line and column of the graph node, `sup`
//!   superclass, `pro` protocols, `m` and `s` methods of instances and of the
//!   class by selector (`l` for a body, `t` result), `p` properties, `iv`
//!   variables of instances.
//! - `functions`: `n`, `l` for a body, `t`, `st` for static ones.
//! - `macros`: names of macros with parameters.
//! - `typedefs`: name to row.
//! - `types`: rows of expressions, see `Index::compute`.

use super::super::dynamic::table::{child, children, Table};
use super::super::nodes;
use super::number;
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

type Place = (u64, u64);

struct Facts<'s> {
    t: Table<'s>,
    classes: Vec<Value>,
    functions: Vec<Value>,
    typedefs: Value,
    macros: Vec<String>,
    /// Class and whether the method is one of the class itself.
    class: Option<(usize, bool)>,
    env: HashMap<String, usize>,
    owner: Option<Place>,
    /// Left sides of assignments.
    setters: HashSet<usize>,
    /// Type names, which the kernel reports only as receivers.
    uses: Vec<(Option<Place>, Place, String, usize)>,
}

pub(crate) fn annotate(file: &mut Value, src: &str, language: &str) {
    let mut parser = tree_sitter::Parser::new();
    let Some(tree) = parser
        .set_language(&crate::objc_language())
        .ok()
        .and_then(|()| parser.parse(src, None))
    else {
        return;
    };
    let mut facts = Facts {
        t: Table::new(src),
        classes: Vec::new(),
        functions: Vec::new(),
        typedefs: json!({}),
        macros: Vec::new(),
        class: None,
        env: HashMap::new(),
        owner: None,
        setters: HashSet::new(),
        uses: Vec::new(),
    };
    facts.visit(tree.root_node());
    facts.finish(file, language);
}

impl<'s> Facts<'s> {
    fn finish(mut self, file: &mut Value, language: &str) {
        self.t.assign(file, "objc", |kind| match kind {
            "calls" => "calls",
            "function_ref" => "value",
            "references" => "type",
            _ => "",
        });
        let mut root = Value::Null;
        let mut ids = HashMap::new();
        for node in nodes(file) {
            if node["kind"] == "file" {
                root = node["id"].clone();
            } else if node["kind"] != "import" {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    ids.entry(place).or_insert_with(|| node["id"].clone());
                }
            }
        }
        let mut told = HashSet::new();
        let added: Vec<_> = self
            .uses
            .into_iter()
            .filter(|_| language == "objc")
            .filter(|(owner, _, name, _)| told.insert((*owner, name.clone())))
            .map(|(owner, (line, column), name, row)| {
                let from = owner.and_then(|place| ids.get(&place)).unwrap_or(&root);
                json!({"fromNodeId":from, "referenceName":name, "referenceKind":"references",
                       "line":line, "column":column, "objc":row})
            })
            .collect();
        if let Some(list) = file["unresolvedReferences"].as_array_mut() {
            list.extend(added);
        }
        if language == "objc" {
            self.t.uses(file, "objc", |kind| match kind {
                "calls" => Some("calls"),
                "type" => Some("references"),
                _ => None,
            });
        }
        file["objc"] = json!({"classes":self.classes, "functions":self.functions, "macros":self.macros,
                              "typedefs":self.typedefs, "types":self.t.rows});
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.t.text(node)
    }

    // Types

    /// Row of a type specifier. `id<P>` is one of its protocols.
    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let name = self.text(node);
                match name {
                    "id" | "SEL" | "Class" | "BOOL" => return 0,
                    "instancetype" => return self.t.add(json!(["it"])),
                    _ => {}
                }
                let row = self.t.add(json!(["C", name]));
                let place = self.t.position(node);
                self.uses.push((self.owner, place, name.to_owned(), row));
                self.t.mark(node, "references", name, row);
                row
            }
            "generic_specifier" => {
                let parts = children(node);
                let rows: Vec<_> = parts.iter().map(|n| self.ty(*n)).collect();
                let name = parts.first().map_or("", |n| self.text(*n));
                self.t
                    .add(json!(["G", name, rows.get(1..).unwrap_or_default()]))
            }
            "protocol_reference_list" => {
                for name in children(node) {
                    let row = self.t.add(json!(["R", self.t.text(name)]));
                    let place = self.t.position(name);
                    self.t.mark(name, "references", self.t.text(name), row);
                    self.uses
                        .push((self.owner, place, self.t.text(name).to_owned(), row));
                }
                0
            }
            "typedefed_specifier"
            | "type_name"
            | "method_type"
            | "struct_declaration"
            | "type_descriptor" => {
                self.inside(node);
                let rows: Vec<_> = children(node)
                    .into_iter()
                    .filter(|n| {
                        !n.kind().ends_with("declarator") && !n.kind().ends_with("qualifier")
                    })
                    .map(|n| self.ty(n))
                    .collect();
                rows.into_iter().find(|row| *row != 0).unwrap_or(0)
            }
            _ => 0,
        }
    }

    /// Enter the types in the parameters of a block or function type.
    fn inside(&mut self, node: Node<'_>) {
        for part in children(node) {
            match part.kind() {
                "parameter_declaration" | "type_descriptor" | "type_name" => {
                    self.declared(part);
                }
                "protocol_reference_list" => {
                    self.ty(part);
                }
                kind if kind.ends_with("declarator") || kind == "parameter_list" => {
                    self.inside(part);
                }
                _ => {}
            }
        }
    }

    /// Type of a declaration, whose type is the first child that names one.
    fn declared(&mut self, node: Node<'_>) -> usize {
        match node.child_by_field_name("type") {
            Some(ty) => {
                let row = self.ty(ty);
                for list in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "protocol_reference_list")
                {
                    self.ty(list);
                }
                // A function enters its own parameters.
                if node.kind() != "function_definition" {
                    self.inside(node);
                }
                row
            }
            None => 0,
        }
    }

    /// Name in a declarator, and whether it is one of a function or block.
    fn name<'t>(&self, mut node: Node<'t>) -> Option<(Node<'t>, bool)> {
        let mut function = false;
        loop {
            match node.kind() {
                "identifier" | "field_identifier" | "type_identifier" => {
                    return Some((node, function))
                }
                "function_declarator" | "block_pointer_declarator" => function = true,
                "array_declarator" => function = true,
                _ => {}
            }
            node = node.child_by_field_name("declarator").or_else(|| {
                children(node)
                    .into_iter()
                    .find(|n| n.kind().ends_with("declarator") || n.kind().ends_with("identifier"))
            })?;
        }
    }

    // Declarations

    fn body(&mut self, node: Node<'_>) {
        let names: Vec<_> = children(node)
            .into_iter()
            .filter(|n| n.kind() == "identifier")
            .collect();
        let Some(name) = names.first() else { return };
        let category = node.child_by_field_name("category");
        let kind = match node.kind() {
            "protocol_declaration" => "protocol",
            _ if category.is_some() => "category",
            _ if self
                .text(node)
                .split(['\n', '{', '<'])
                .next()
                .is_some_and(|l| l.contains('(')) =>
            {
                "extension"
            }
            "class_implementation" => "implementation",
            _ => "interface",
        };
        let place = self.t.position(node);
        let mut class = json!({"n":self.text(*name), "k":kind, "l":[place.0, place.1]});
        if matches!(kind, "category" | "extension") {
            let row = self.t.add(json!(["C", self.t.text(*name)]));
            self.t.mark(*name, "references", self.t.text(*name), row);
        }
        let owner = self.owner.replace(place);
        if let Some(base) = node.child_by_field_name("superclass") {
            class["sup"] = self.text(base).into();
        }
        let lists: Vec<_> = children(node)
            .into_iter()
            .filter(|n| {
                matches!(
                    n.kind(),
                    "protocol_reference_list" | "parameterized_arguments"
                )
            })
            .flat_map(children)
            .map(|n| self.text(n))
            .collect();
        class["pro"] = lists.into();
        let index = self.classes.len();
        self.classes.push(class);
        self.class = Some((index, false));
        self.members(node, index);
        self.class = None;
        self.owner = owner;
    }

    fn members(&mut self, node: Node<'_>, class: usize) {
        for member in children(node) {
            match member.kind() {
                "property_declaration" => {
                    let place = self.t.position(member);
                    let owner = self.owner.replace(place);
                    for part in children(member)
                        .into_iter()
                        .filter(|n| n.kind() == "struct_declaration")
                    {
                        self.fields(part, class, "p");
                    }
                    self.owner = owner;
                }
                "instance_variables" => {
                    for part in children(member) {
                        for part in children(part)
                            .into_iter()
                            .filter(|n| n.kind() == "struct_declaration")
                        {
                            self.fields(part, class, "iv");
                        }
                    }
                }
                "property_implementation" => {
                    if let [property, variable] = children(member)[..] {
                        let row = self.t.add(json!(["P", class, self.t.text(property)]));
                        self.classes[class]["iv"][self.t.text(variable)] = row.into();
                    }
                }
                "method_declaration" | "method_definition" => self.method(member, class),
                "implementation_definition" | "qualified_protocol_interface_declaration" => {
                    self.members(member, class)
                }
                // Members of all branches of `#if`.
                kind if kind.starts_with("preproc_if") || kind.starts_with("preproc_el") => {
                    self.members(member, class)
                }
                "identifier" | "protocol_reference_list" | "parameterized_arguments" => {}
                _ => self.visit(member),
            }
        }
    }

    fn fields(&mut self, node: Node<'_>, class: usize, list: &str) {
        let row = self.ty(node);
        for part in children(node)
            .into_iter()
            .filter(|n| n.kind() == "struct_declarator")
        {
            if let Some((name, function)) = part.named_child(0).and_then(|n| self.name(n)) {
                self.classes[class][list][self.t.text(name)] =
                    if function { 0 } else { row }.into();
            }
        }
    }

    fn method(&mut self, node: Node<'_>, class: usize) {
        let single = self.text(node).starts_with('+');
        let place = self.t.position(node);
        let body = child(node, "compound_statement");
        let owner = self.owner;
        if body.is_some() {
            self.owner = Some(place);
        }
        let result = child(node, "method_type").map_or(0, |n| self.ty(n));
        let mut selector = String::new();
        let env = std::mem::take(&mut self.env);
        for part in children(node) {
            match part.kind() {
                "identifier" => selector.push_str(self.text(part)),
                "method_parameter" => {
                    selector.push(':');
                    let row = child(part, "method_type").map_or(0, |n| self.ty(n));
                    if let Some(name) = children(part)
                        .into_iter()
                        .rev()
                        .find(|n| n.kind() == "identifier")
                    {
                        self.env.insert(self.t.text(name).to_owned(), row);
                    }
                }
                _ => {}
            }
        }
        let mut method = json!({"t":result});
        if let Some(body) = body {
            method["l"] = json!([place.0, place.1]);
            self.class = Some((class, single));
            self.visit(body);
            self.class = Some((class, false));
        }
        let own = &mut self.classes[class][if single { "s" } else { "m" }][&selector];
        // Alternatives under `#if` leave the target open.
        if !own.is_null() && !own["l"].is_null() {
            method["many"] = true.into();
        }
        *own = method;
        self.env = env;
        self.owner = owner;
    }

    fn function(&mut self, node: Node<'_>) {
        let Some(declarator) = node.child_by_field_name("declarator") else {
            return;
        };
        let row = self.declared(node);
        // After a syntax error a parameter can look like a function.
        let Some((name, true)) = self.name(declarator) else {
            return;
        };
        let place = self.t.position(node);
        let name = self.text(name).to_owned();
        let fixed = children(node)
            .iter()
            .any(|n| n.kind() == "storage_class_specifier" && self.text(*n) == "static");
        let mut function = json!({"n":name, "t":row, "st":fixed});
        if let Some(body) = node.child_by_field_name("body") {
            function["l"] = json!([place.0, place.1]);
            let env = std::mem::take(&mut self.env);
            let owner = self.owner.replace(place);
            self.parameters(declarator);
            self.visit(body);
            self.env = env;
            self.owner = owner;
        }
        self.functions.push(function);
    }

    fn parameters(&mut self, node: Node<'_>) {
        for part in children(node) {
            if part.kind() == "parameter_declaration" {
                let row = self.declared(part);
                if let Some((name, function)) = part
                    .child_by_field_name("declarator")
                    .and_then(|n| self.name(n))
                {
                    self.env
                        .insert(self.t.text(name).to_owned(), if function { 0 } else { row });
                }
            } else if part.kind().ends_with("declarator") || part.kind() == "parameter_list" {
                self.parameters(part);
            }
        }
    }

    // Statements

    fn declaration(&mut self, node: Node<'_>) {
        let row = self.declared(node);
        for part in children(node) {
            if !part.kind().ends_with("declarator") && part.kind() != "identifier" {
                continue;
            }
            let value = part.child_by_field_name("value").map(|n| self.row(n));
            let Some((name, function)) = self.name(part) else {
                continue;
            };
            let name = self.text(name).to_owned();
            if function && value.is_none() && self.text(part).contains('(') && self.owner.is_none()
            {
                self.functions.push(json!({"n":name, "t":row}));
                continue;
            }
            // `__auto_type x = value;` and `__typeof(self) x = value;`
            let copied = self
                .text(node)
                .split('=')
                .next()
                .is_some_and(|l| l.contains("__auto_type") || l.contains("typeof"));
            let row = if copied { value.unwrap_or(0) } else { row };
            self.env.insert(name, if function { 0 } else { row });
        }
    }

    fn visit(&mut self, node: Node<'_>) {
        match node.kind() {
            "class_interface" | "class_implementation" | "protocol_declaration" => self.body(node),
            "function_definition" => self.function(node),
            "declaration" => self.declaration(node),
            // A macro that only exists on request.
            "preproc_function_def"
                if node.parent().is_some_and(|n| {
                    n.kind() == "preproc_ifdef" && self.text(n).starts_with("#ifdef")
                }) => {}
            "enum_specifier" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.typedefs[self.t.text(name)] = 0.into();
                }
                children(node).into_iter().for_each(|n| self.visit(n));
            }
            "preproc_function_def" => {
                self.macros.extend(
                    node.child_by_field_name("name")
                        .map(|n| self.text(n).to_owned()),
                );
            }
            "type_definition" => {
                let row = self.declared(node);
                let declarator = node.child_by_field_name("declarator");
                if let Some((name, function)) = declarator.and_then(|n| self.name(n)) {
                    self.typedefs[self.t.text(name)] = if function { 0 } else { row }.into();
                }
            }
            "compound_statement" => {
                let env = self.env.clone();
                children(node).into_iter().for_each(|n| self.visit(n));
                self.env = env;
            }
            "for_statement" | "for_in_statement" => {
                let env = self.env.clone();
                let row = self.declared(node);
                if row != 0 || node.child_by_field_name("type").is_some() {
                    if let Some(name) = children(node).get(1).and_then(|n| self.name(*n)) {
                        self.env.insert(self.t.text(name.0).to_owned(), row);
                    }
                }
                let ty = node.child_by_field_name("type");
                children(node)
                    .into_iter()
                    .filter(|n| Some(*n) != ty)
                    .for_each(|n| self.visit(n));
                self.env = env;
            }
            "block_literal" => {
                self.row(node);
            }
            kind if kind.ends_with("_expression") || kind.ends_with("identifier") => {
                self.row(node);
            }
            _ => children(node).into_iter().for_each(|n| self.visit(n)),
        }
    }

    // Expressions

    fn message(&mut self, node: Node<'_>) -> usize {
        let mut selector = String::new();
        let mut cursor = node.walk();
        let words: Vec<_> = node.children_by_field_name("method", &mut cursor).collect();
        let labels = node
            .children(&mut node.walk())
            .filter(|n| n.kind() == ":")
            .count();
        for word in &words {
            selector.push_str(self.text(*word));
            if labels > 0 {
                selector.push(':');
            }
        }
        // An argument can be a message as well, but it starts later.
        let site = self.t.site(node, "calls", "");
        let receiver = node.child_by_field_name("receiver");
        let row = match receiver {
            Some(name) if name.kind() == "identifier" => self.receiver(name),
            Some(other) => self.row(other),
            None => 0,
        };
        for part in children(node)
            .into_iter()
            .filter(|n| Some(*n) != receiver && !words.contains(n))
        {
            self.visit(part);
        }
        if row == 0 {
            return 0;
        }
        let row = self.t.add(json!(["M", row, selector]));
        self.t.fill(site, row);
        if let Some(word) = words.first() {
            self.t.mark(*word, "calls", self.t.text(*word), row);
        }
        row
    }

    fn receiver(&mut self, node: Node<'_>) -> usize {
        let name = self.text(node);
        if let Some(&row) = self.env.get(name) {
            return row;
        }
        match (name, self.class) {
            ("self", Some((class, single))) => self.t.add(json!(["self", class, single])),
            ("super", Some((class, single))) => self.t.add(json!(["super", class, single])),
            (_, class) => {
                // A variable of the class, or the name of a class.
                let site = self.t.site(node, "type", name);
                let row = self.t.add(json!(["V", class.map(|c| c.0), name]));
                self.t.fill(site, row);
                let site = self.t.site(node, "value", name);
                let function = self.t.add(json!(["F", name]));
                self.t.fill(site, function);
                row
            }
        }
    }

    fn row(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "identifier" => match self.text(node) {
                "nil" | "NULL" | "YES" | "NO" | "_cmd" => 0,
                _ => self.receiver(node),
            },
            "message_expression" => self.message(node),
            "field_expression" => {
                let Some(object) = node.child_by_field_name("argument") else {
                    return 0;
                };
                let row = self.row(object);
                let field = node
                    .child_by_field_name("field")
                    .map_or("", |n| self.text(n));
                if row == 0 {
                    return 0;
                }
                // `object->variable`
                let kind = if self.src_between(object, node).starts_with("->") {
                    "I"
                } else {
                    "D"
                };
                let row = self.t.add(json!([kind, row, field]));
                if let Some(name) = node.child_by_field_name("field").filter(|_| kind == "D") {
                    // `object.name = value` sends `setName:`.
                    if self.setters.contains(&node.id()) {
                        let object = number(&self.t.rows[row][1]);
                        let sent = self.t.add(json!(["W", object, field]));
                        self.t.mark(name, "calls", field, sent);
                    } else {
                        self.t.mark(name, "calls", field, row);
                    }
                }
                row
            }
            "parenthesized_expression" => children(node)
                .into_iter()
                .map(|n| self.row(n))
                .last()
                .unwrap_or(0),
            "cast_expression" => {
                let row = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                if let Some(value) = node.child_by_field_name("value") {
                    self.row(value);
                }
                row
            }
            "call_expression" => {
                let Some(function) = node.child_by_field_name("function") else {
                    return 0;
                };
                let mut result = 0;
                if function.kind() == "identifier" && !self.env.contains_key(self.t.text(function))
                {
                    let site = self.t.site(node, "calls", self.t.text(function));
                    result = self.t.add(json!(["F", self.t.text(function)]));
                    self.t.fill(site, result);
                } else if function.kind() == "field_expression" {
                    // `make.left.equalTo(x)` calls the block that the getter returns.
                    let name = function
                        .child_by_field_name("field")
                        .map_or("", |n| self.t.text(n));
                    let site = self.t.site(node, "calls", name);
                    result = self.row(function);
                    self.t.fill(site, result);
                } else {
                    self.row(function);
                }
                node.child_by_field_name("arguments")
                    .map(children)
                    .into_iter()
                    .flatten()
                    .for_each(|n| self.visit(n));
                result
            }
            "assignment_expression" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.setters.insert(left.id());
                }
                let row = node.child_by_field_name("left").map_or(0, |n| self.row(n));
                if let Some(right) = node.child_by_field_name("right") {
                    self.row(right);
                }
                row
            }
            "conditional_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.row(n)).collect();
                match rows[..] {
                    [_, first, second] if first == second => first,
                    [_, first, 0] => first,
                    [_, 0, second] => second,
                    _ => 0,
                }
            }
            "subscript_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.row(n)).collect();
                match rows.first() {
                    Some(&row) if row != 0 => self.t.add(json!(["E", row])),
                    _ => 0,
                }
            }
            "selector_expression" => {
                if let Some((class, single)) = self.class {
                    let name = self.text(node).trim_start_matches("@selector").trim();
                    let name = name
                        .trim_start_matches('(')
                        .trim_end_matches(')')
                        .trim()
                        .to_owned();
                    let me = self.t.add(json!(["self", class, single]));
                    let row = self.t.add(json!(["M", me, name]));
                    for part in children(node) {
                        self.t.replace(part, "value", row);
                    }
                }
                0
            }
            "block_literal" => {
                let env = self.env.clone();
                self.parameters(node);
                children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "compound_statement")
                    .for_each(|n| self.visit(n));
                self.env = env;
                0
            }
            "string_literal" | "string_expression" => 0,
            _ => {
                children(node).into_iter().for_each(|n| self.visit(n));
                0
            }
        }
    }

    fn src_between(&self, first: Node<'_>, whole: Node<'_>) -> &'s str {
        self.t.src[first.end_byte()..whole.end_byte()].trim_start()
    }
}
