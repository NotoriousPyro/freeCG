// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one PHP file for the resolver.
//!
//! `file["php"]` holds:
//! - `classes`: `n` full name, `k` kind, `l` line and column of the graph node,
//!   `b` parent, `i` interfaces, `u` traits, `m` methods by lower case name,
//!   `f` types of properties, `c` types of constants, `x` and `as` trait rules.
//!   A method has `l` and `t`, its return type.
//! - `functions`: `n` full name, `l`, `t`, `if` for conditional ones.
//! - `aliases`: new names from `class_alias`, with the row of the class.
//! - `types`: rows of types and expressions. The first element is the operation,
//!   see `Index::compute`. A class is stored by its full name, because imports
//!   and the namespace of the file already decide it.
//!
//! Variables follow the control flow: branches join, `instanceof` narrows, and
//! doc comments give types where declarations have none.

use super::super::dynamic::table::{child, children, Table};
use super::super::{nodes, runtime};
use crate::value::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

type Env = BTreeMap<String, usize>;
/// Owner, place, kind, name and row of a site that the kernel does not report.
type Added = (Option<(u64, u64)>, (u64, u64), &'static str, String, usize);
/// The scalar row. Row zero is unknown.
const SCALAR: usize = 1;

struct Facts<'s> {
    t: Table<'s>,
    space: String,
    uses: HashMap<String, String>,
    functions_used: HashMap<String, String>,
    classes: Vec<Value>,
    functions: Vec<Value>,
    /// `class_alias` calls: new name and row of the class.
    aliases: Vec<Value>,
    class: Option<usize>,
    env: Env,
    /// Type parameters of doc comments with the row of their bound.
    templates: Vec<HashMap<String, usize>>,
    conditions: usize,
    /// Type of the parameters of the closure that comes next.
    hint: usize,
    /// Types assigned to properties of `$this` in the current class.
    assigned: HashMap<String, Vec<usize>>,
    /// Variables at each `break` and `continue` of the loops around.
    exits: Vec<Vec<Env>>,
    /// Position of the graph node around the current code.
    owner: Option<(u64, u64)>,
    /// Sites that the kernel does not report: (owner, position, kind, name, row).
    added: Vec<Added>,
}

pub(crate) fn annotate(file: &mut Value, src: &str) {
    let mut parser = tree_sitter::Parser::new();
    let tree = codegraph_kernel::grammar_for("php")
        .filter(|grammar| parser.set_language(grammar).is_ok())
        .and_then(|_| parser.parse(src, None));
    let Some(tree) = tree else { return };
    let mut facts = Facts {
        t: Table::new(src),
        space: String::new(),
        uses: HashMap::new(),
        functions_used: HashMap::new(),
        classes: Vec::new(),
        functions: Vec::new(),
        aliases: Vec::new(),
        class: None,
        env: Env::new(),
        templates: Vec::new(),
        conditions: 0,
        hint: 0,
        assigned: HashMap::new(),
        exits: Vec::new(),
        owner: None,
        added: Vec::new(),
    };
    facts.t.add(json!(["X"]));
    facts.block(tree.root_node());
    facts.finish(file);
    runtime::record(file, runtime::find(tree.root_node(), src, "php"));
}

fn doc_of<'s>(facts: &Facts<'s>, node: Node<'_>) -> &'s str {
    let before = node.prev_named_sibling().filter(|n| n.kind() == "comment");
    before
        .map(|n| facts.t.text(n))
        .filter(|t| t.starts_with("/**"))
        .unwrap_or("")
}

/// The type and the rest of a doc line, split at the first space outside brackets.
fn split_type(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let mut depth = 0;
    let mut last = ' ';
    for (at, c) in text.char_indices() {
        match c {
            '<' | '(' | '{' | '[' => depth += 1,
            '>' | ')' | '}' | ']' => depth -= 1,
            c if c.is_whitespace() && depth <= 0 => {
                let rest = text[at..].trim_start();
                if !matches!(last, '|' | '&' | ':') && !rest.starts_with(['|', '&']) {
                    return (&text[..at], rest);
                }
            }
            _ => {}
        }
        if !c.is_whitespace() {
            last = c;
        }
    }
    (text, "")
}

/// Doc tags as (tag, text). Text can go on over several lines.
fn tags(doc: &str) -> Vec<(&str, String)> {
    let mut found: Vec<(&str, String)> = Vec::new();
    for line in doc.lines() {
        let line = line.trim().trim_start_matches("/**").trim_end_matches("*/");
        let line = line.trim().trim_start_matches('*').trim();
        if let Some(tag) = line.strip_prefix('@') {
            let end = tag.find(|c: char| c.is_whitespace()).unwrap_or(tag.len());
            let name = tag[..end]
                .trim_start_matches("phpstan-")
                .trim_start_matches("psalm-");
            found.push((name, tag[end..].trim().to_owned()));
        } else if let Some((_, text)) = found.last_mut() {
            text.push(' ');
            text.push_str(line);
        }
    }
    found
}

impl<'s> Facts<'s> {
    fn finish(mut self, file: &mut Value) {
        self.t.assign(file, "php", |kind| match kind {
            "calls" => "calls",
            "instantiates" => "new",
            "function_ref" => "value",
            "imports" => "",
            _ => "type",
        });
        let mut ids = HashMap::new();
        let mut root = Value::Null;
        for node in nodes(file) {
            if matches!(node["kind"].as_str(), Some("file" | "namespace")) {
                root = node["id"].clone();
            } else if node["kind"] != "import" {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    ids.entry(place).or_insert_with(|| node["id"].clone());
                }
            }
        }
        let mut seen = HashSet::new();
        let added: Vec<_> = self
            .added
            .into_iter()
            .filter(|(owner, _, kind, name, row)| {
                *row != 0 && seen.insert((*owner, *kind, name.clone(), *row))
            })
            .filter_map(|(owner, (line, column), kind, name, row)| {
                let from = owner.and_then(|place| ids.get(&place)).unwrap_or(&root);
                (!from.is_null()).then(|| {
                    json!({"fromNodeId":from, "referenceName":name, "referenceKind":kind,
                           "line":line, "column":column, "php":row})
                })
            })
            .collect();
        if let Some(list) = file["unresolvedReferences"].as_array_mut() {
            list.extend(added);
        }
        // A text that is spelled like a function need not be its name.
        self.t.uses(file, "php", |kind| match kind {
            "calls" => Some("calls"),
            "new" => Some("instantiates"),
            "type" => Some("references"),
            _ => None,
        });
        file["php"] = json!({"classes":self.classes, "functions":self.functions, "aliases":self.aliases, "types":self.t.rows});
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.t.text(node)
    }

    fn within(&self, name: &str) -> String {
        if self.space.is_empty() {
            name.to_owned()
        } else {
            format!("{}\\{name}", self.space)
        }
    }

    /// Full name of a class as written in this file.
    fn full(&self, name: &str) -> String {
        let name: String = name.split_whitespace().collect();
        if let Some(name) = name.strip_prefix('\\') {
            return name.to_owned();
        }
        let (first, rest) = name
            .split_once('\\')
            .map_or((name.as_str(), None), |(a, b)| (a, Some(b)));
        if first.eq_ignore_ascii_case("namespace") {
            return self.within(rest.unwrap_or_default());
        }
        match (self.uses.get(&first.to_lowercase()), rest) {
            (Some(full), Some(rest)) => format!("{full}\\{rest}"),
            (Some(full), None) => full.clone(),
            _ => self.within(&name),
        }
    }

    // Types

    fn union(&mut self, rows: Vec<usize>) -> usize {
        let mut parts: Vec<usize> = rows.into_iter().filter(|&row| row != SCALAR).collect();
        parts.sort_unstable();
        parts.dedup();
        match parts[..] {
            [] => SCALAR,
            [row] => row,
            _ if parts.contains(&0) => 0,
            _ => self.t.add(json!(["U", parts])),
        }
    }

    /// Row of a class name. `self` and the like depend on the class around.
    fn named(&mut self, name: &str) -> usize {
        let lower = name.to_lowercase();
        // Doc comments write `integer` for a scalar and `Integer` for a class.
        match if name.starts_with(char::is_uppercase) && lower != "null" {
            ""
        } else {
            lower.as_str()
        } {
            "self" | "static" | "parent" | "$this" => match self.class {
                Some(class) => {
                    let kind = if lower == "$this" { "static" } else { &lower };
                    self.t.add(json!([kind, class]))
                }
                None => 0,
            },
            "null" | "int" | "integer" | "float" | "double" | "string" | "bool" | "boolean"
            | "true" | "false" | "void" | "never" | "scalar" | "resource" | "numeric"
            | "no-return" => SCALAR,
            "mixed" | "object" | "callable" | "array" | "iterable" | "list" | "self::class" => 0,
            _ if name.contains('-')
                || !name.starts_with(['_', '\\']) && !name.starts_with(char::is_alphabetic) =>
            {
                if lower.starts_with("class-") || lower.contains("array") || lower.contains("list")
                {
                    0
                } else {
                    SCALAR
                }
            }
            _ if lower.starts_with("class-string") => 0,
            _ => match self.templates.iter().rev().find_map(|t| t.get(name)) {
                Some(&row) => row,
                None => self.class_row(name),
            },
        }
    }

    /// Row of a class name in code, where `Double` is not a scalar.
    fn class_row(&mut self, name: &str) -> usize {
        if matches!(
            name.to_lowercase().as_str(),
            "self" | "static" | "parent" | "null" | "mixed" | "object"
        ) {
            return self.named(name);
        }
        let full = self.full(name);
        self.t.add(json!(["C", full]))
    }

    /// Row of a type node. `sites` reports classes that the kernel does not.
    fn ty(&mut self, node: Node<'_>, sites: bool) -> usize {
        match node.kind() {
            "name" | "qualified_name" => {
                let row = self.class_row(self.t.text(node));
                let name = self.t.text(node).rsplit('\\').next().unwrap_or_default();
                let own = matches!(name, "self" | "static" | "parent");
                if sites {
                    if !own {
                        self.t.mark(node, "references", name, row);
                    }
                    if row > SCALAR && self.t.rows[row][0] == "C" {
                        let place = self.t.position(node);
                        self.added
                            .push((self.owner, place, "references", name.to_owned(), row));
                    }
                } else {
                    let site = self.t.site(node, "type", name);
                    self.t.fill(site, row);
                }
                row
            }
            "union_type" | "type_list" | "disjunctive_normal_form_type" => {
                let rows = children(node)
                    .into_iter()
                    .map(|n| self.ty(n, sites))
                    .collect();
                self.union(rows)
            }
            "intersection_type" => {
                let rows: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| self.ty(n, sites))
                    .collect();
                self.t.add(json!(["I", rows]))
            }
            "primitive_type" => self.named(self.t.text(node)),
            _ => {
                let rows = children(node)
                    .into_iter()
                    .map(|n| self.ty(n, sites))
                    .collect();
                self.union(rows)
            }
        }
    }

    /// Row of a type in a doc comment.
    fn doc(&mut self, text: &str) -> usize {
        let text = text.trim();
        let mut depth = 0;
        let mut parts = Vec::new();
        let mut from = 0;
        let mut both = false;
        for (at, c) in text.char_indices() {
            match c {
                '<' | '(' | '{' | '[' => depth += 1,
                '>' | ')' | '}' | ']' => depth -= 1,
                '|' | '&' if depth == 0 => {
                    both |= c == '&';
                    parts.push(&text[from..at]);
                    from = at + 1;
                }
                _ => {}
            }
        }
        parts.push(&text[from..]);
        if parts.len() > 1 {
            let rows: Vec<_> = parts.into_iter().map(|part| self.doc(part)).collect();
            return if both {
                self.t.add(json!(["I", rows]))
            } else {
                self.union(rows)
            };
        }
        let text = text.trim_start_matches('?').trim();
        if let Some(inner) = text.strip_suffix("[]") {
            let row = self.doc(inner);
            return self.array(row);
        }
        if let Some(inner) = text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            return self.doc(inner);
        }
        let end = text.find(['<', '{', '(']).unwrap_or(text.len());
        let (name, rest) = (&text[..end], &text[end..]);
        let collection = matches!(
            name.trim_start_matches('\\').to_lowercase().as_str(),
            "array"
                | "list"
                | "iterable"
                | "non-empty-array"
                | "non-empty-list"
                | "traversable"
                | "iterator"
                | "generator"
                | "iteratoraggregate"
                | "arrayiterator"
                | "arrayobject"
        );
        if collection && rest.starts_with('<') {
            let inner = rest[1..].trim_end().trim_end_matches('>');
            let mut depth = 0;
            let mut parts = vec![String::new()];
            for c in inner.chars() {
                match c {
                    '<' | '(' | '{' | '[' => depth += 1,
                    '>' | ')' | '}' | ']' => depth -= 1,
                    ',' if depth == 0 => {
                        parts.push(String::new());
                        continue;
                    }
                    _ => {}
                }
                parts.last_mut().unwrap_or(&mut String::new()).push(c);
            }
            // A generator yields its second argument.
            let place = if name.to_lowercase().ends_with("generator") {
                1
            } else {
                parts.len() - 1
            };
            let row = parts.get(place).map_or(0, |part| self.doc(part));
            return self.array(row);
        }
        if name == "class-string" && rest.starts_with('<') {
            let row = self.doc(rest[1..].trim_end().trim_end_matches('>'));
            return self.wrap("S", row);
        }
        if name.is_empty()
            || name.starts_with(['"', '\''])
            || name.starts_with(|c: char| c.is_ascii_digit())
        {
            return SCALAR;
        }
        if name.contains("::") {
            return 0;
        }
        self.named(name)
    }

    fn array(&mut self, row: usize) -> usize {
        if row == 0 {
            0
        } else {
            self.t.add(json!(["A", row]))
        }
    }

    /// The declared type, or a better one from the doc comment.
    fn either(&mut self, declared: usize, doc: Option<&str>) -> usize {
        let row = doc.map_or(0, |text| self.doc(split_type(text).0));
        if row > SCALAR || declared == 0 {
            row
        } else {
            declared
        }
    }

    // Declarations

    fn templates_of(&mut self, doc: &str, node: Option<Node<'_>>) {
        let mut names = HashMap::new();
        for (tag, text) in tags(doc) {
            if tag.starts_with("template") || matches!(tag, "type" | "import-type") {
                let mut words = text.split_whitespace();
                let Some(name) = words.next() else { continue };
                let bound = if words.next() == Some("of") {
                    words.next()
                } else {
                    None
                };
                let mut row = bound.map_or(0, |bound| self.doc(bound));
                // A parameter of this type or with the name of this class.
                let given = tags(doc)
                    .iter()
                    .filter(|(tag, _)| *tag == "param")
                    .find_map(|(_, text)| {
                        let (ty, rest) = split_type(text);
                        let class = ty
                            .split('|')
                            .any(|ty| ty == format!("class-string<{name}>"));
                        let own = ty.split('|').any(|ty| ty.trim_start_matches('?') == name);
                        (class || own).then(|| {
                            rest.split_whitespace()
                                .next()
                                .map(|n| (n.to_owned(), class))
                        })?
                    });
                let list = node
                    .and_then(|n| n.child_by_field_name("parameters"))
                    .map(children)
                    .unwrap_or_default();
                let place = given.as_ref().and_then(|(own, _)| {
                    list.iter().position(|p| {
                        p.child_by_field_name("name")
                            .is_some_and(|n| self.text(n) == own)
                    })
                });
                if let (Some(place), Some((_, class))) = (place, &given) {
                    row = self.t.add(json!(["T", place, class, row]));
                }
                names.insert(name.to_owned(), row);
            }
        }
        self.templates.push(names);
    }

    fn uses(&mut self, node: Node<'_>) {
        let whole = self.text(node);
        let kind = whole.trim_start()[3.min(whole.len())..].trim_start();
        let prefix = child(node, "namespace_name").map_or("", |n| self.text(n));
        let mut pending = children(node);
        while let Some(clause) = pending.pop() {
            if clause.kind() == "namespace_use_group" {
                pending.extend(children(clause));
                continue;
            }
            if clause.kind() != "namespace_use_clause" {
                continue;
            }
            let alias = clause.child_by_field_name("alias");
            let Some(name) = children(clause).into_iter().find(|n| Some(*n) != alias) else {
                continue;
            };
            let name = self.text(name).trim_start_matches('\\');
            let full = if prefix.is_empty() {
                name.to_owned()
            } else {
                format!("{prefix}\\{name}")
            };
            let alias = alias
                .map_or(full.rsplit('\\').next().unwrap_or_default(), |n| {
                    self.text(n)
                })
                .to_owned();
            let function =
                kind.starts_with("function ") || self.text(clause).starts_with("function ");
            let constant = kind.starts_with("const ") || self.text(clause).starts_with("const ");
            if constant {
                continue;
            }
            if function {
                self.functions_used.insert(alias.to_lowercase(), full);
            } else {
                self.uses.insert(alias.to_lowercase(), full);
            }
        }
    }

    fn class_like(&mut self, node: Node<'_>) -> usize {
        let name = node.child_by_field_name("name").map(|n| self.text(n));
        let kind = match node.kind() {
            "interface_declaration" => "interface",
            "trait_declaration" => "trait",
            "enum_declaration" => "enum",
            _ => "class",
        };
        let index = self.classes.len();
        let mut class = json!({"n":name.map(|n| self.within(n)), "k":kind});
        if name.is_some() {
            let (line, column) = self.t.position(node);
            class["l"] = json!([line, column]);
        }
        if self.conditions > 0 {
            class["if"] = true.into();
        }
        self.classes.push(class);
        let outer = self.class;
        let env = std::mem::take(&mut self.env);
        let owner = self.owner;
        if name.is_some() {
            self.owner = Some(self.t.position(node));
        }
        for clause in children(node) {
            match clause.kind() {
                "base_clause" => {
                    let bases: Vec<_> = children(clause)
                        .into_iter()
                        .map(|n| (n, self.ty(n, false)))
                        .collect();
                    let key = if kind == "interface" { "i" } else { "b" };
                    self.classes[index][key] =
                        bases.iter().map(|b| self.t.rows[b.1][1].clone()).collect();
                    // The kernel reports the first base only.
                    for (n, row) in bases.into_iter().skip(1) {
                        let place = self.t.position(n);
                        let name = self
                            .text(n)
                            .rsplit('\\')
                            .next()
                            .unwrap_or_default()
                            .to_owned();
                        self.added.push((self.owner, place, "extends", name, row));
                    }
                }
                "class_interface_clause" => {
                    let bases: Vec<_> = children(clause)
                        .into_iter()
                        .map(|n| self.ty(n, false))
                        .collect();
                    self.classes[index]["i"] =
                        bases.iter().map(|&b| self.t.rows[b][1].clone()).collect();
                }
                _ => {}
            }
        }
        self.class = Some(index);
        let doc = doc_of(self, node);
        self.templates_of(doc, None);
        for (tag, text) in tags(doc) {
            if matches!(tag, "property" | "property-read" | "property-write") {
                let (ty, rest) = split_type(&text);
                if let Some(name) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.strip_prefix('$'))
                {
                    let row = self.doc(ty);
                    self.classes[index]["f"][name] = row.into();
                }
            }
        }
        let before = std::mem::take(&mut self.assigned);
        if let Some(body) = node.child_by_field_name("body") {
            for member in children(body) {
                self.member(member, index);
            }
        }
        let assigned = std::mem::replace(&mut self.assigned, before);
        let open: Vec<_> = self.classes[index]["open"]
            .as_array()
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        if let Some(class) = self.classes[index].as_object_mut() {
            class.remove("open");
        }
        for name in open.iter().filter_map(Value::as_str) {
            if let Some(rows) = assigned.get(name) {
                let row = self.union(rows.clone());
                self.classes[index]["f"][name] = row.into();
            }
        }
        self.templates.pop();
        self.class = outer;
        self.env = env;
        self.owner = owner;
        index
    }

    fn member(&mut self, node: Node<'_>, class: usize) {
        match node.kind() {
            "use_declaration" => {
                let mut traits = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "name" | "qualified_name" => {
                            let name = self.text(part);
                            let row = self.named(name);
                            traits.push(self.t.rows[row][1].clone());
                            let site = self.t.site(
                                node,
                                "type",
                                name.rsplit('\\').next().unwrap_or_default(),
                            );
                            self.t.fill(site, row);
                        }
                        "use_list" => self.rules(part, class),
                        _ => {}
                    }
                }
                match self.classes[class]["u"].as_array_mut() {
                    Some(list) => list.extend(traits),
                    None => self.classes[class]["u"] = traits.into(),
                }
            }
            "property_declaration" => {
                let doc = doc_of(self, node);
                let place = child(node, "property_element").map(|n| self.t.position(n));
                let hidden =
                    child(node, "visibility_modifier").is_some_and(|n| self.text(n) == "private");
                let owner = self.owner;
                self.owner = place.or(owner);
                let declared = node
                    .child_by_field_name("type")
                    .map_or(0, |n| self.ty(n, true));
                self.owner = owner;
                let texts = tags(doc);
                let doc = texts
                    .iter()
                    .find(|(tag, _)| *tag == "var")
                    .map(|(_, text)| text.as_str());
                let row = self.either(declared, doc);
                for element in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "property_element")
                {
                    let name = element
                        .child_by_field_name("name")
                        .map_or("", |n| self.text(n));
                    let name = name.trim_start_matches('$');
                    self.classes[class]["f"][name] = row.into();
                    // The class makes every assignment to a private property.
                    if row == 0 && hidden && node.child_by_field_name("type").is_none() {
                        match self.classes[class]["open"].as_array_mut() {
                            Some(list) => list.push(name.into()),
                            None => self.classes[class]["open"] = json!([name]),
                        }
                    }
                    if let Some(value) = element.child_by_field_name("default_value") {
                        self.visit(value);
                    }
                }
            }
            "const_declaration" => {
                for element in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "const_element")
                {
                    let parts = children(element);
                    if let [name, .., value] = parts[..] {
                        let row = self.visit(value);
                        self.classes[class]["c"][self.t.text(name)] = row.into();
                    }
                }
            }
            "enum_case" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let row = self.t.add(json!(["self", class]));
                    self.classes[class]["c"][self.t.text(name)] = row.into();
                }
            }
            "method_declaration" => {
                let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)) else {
                    return;
                };
                let (line, column) = self.t.position(node);
                let doc = doc_of(self, node);
                self.templates_of(doc, Some(node));
                let owner = self.owner.replace((line, column));
                let row = self.callable(node, doc, true);
                self.owner = owner;
                self.templates.pop();
                self.classes[class]["m"][name.to_lowercase()] =
                    json!({"l":[line, column], "t":row});
                if child(node, "abstract_modifier").is_some() {
                    self.classes[class]["m"][name.to_lowercase()]["ab"] = true.into();
                }
            }
            _ => {}
        }
    }

    /// `insteadof` and `as` in a trait use.
    fn rules(&mut self, list: Node<'_>, class: usize) {
        for rule in children(list) {
            let parts = children(rule);
            let Some(first) = parts.first() else { continue };
            let (from, method) = if first.kind() == "class_constant_access_expression" {
                let pair = children(*first);
                let row = pair.first().map_or(0, |n| self.named(self.t.text(*n)));
                (
                    self.t.rows[row][1].clone(),
                    pair.last().map_or("", |n| self.text(*n)),
                )
            } else {
                (Value::Null, self.text(*first))
            };
            let (key, value) = if rule.kind() == "use_instead_of_clause" {
                let others: Vec<_> = parts[1..]
                    .iter()
                    .map(|n| {
                        let row = self.named(self.t.text(*n));
                        self.t.rows[row][1].clone()
                    })
                    .collect();
                ("x", json!([method.to_lowercase(), others]))
            } else {
                let Some(alias) = parts[1..].iter().find(|n| n.kind() == "name") else {
                    continue;
                };
                (
                    "as",
                    json!([
                        self.text(*alias).to_lowercase(),
                        from,
                        method.to_lowercase()
                    ]),
                )
            };
            match self.classes[class][key].as_array_mut() {
                Some(list) => list.push(value),
                None => self.classes[class][key] = json!([value]),
            }
        }
    }

    /// Parameters, body and result of a function or method.
    fn callable(&mut self, node: Node<'_>, doc: &str, known: bool) -> usize {
        let outer = std::mem::take(&mut self.env);
        let conditions = std::mem::take(&mut self.conditions);
        let exits = std::mem::take(&mut self.exits);
        if self.class.is_some() && child(node, "static_modifier").is_none() {
            let row = self.named("$this");
            self.env.insert("$this".into(), row);
        }
        let tags = tags(doc);
        self.parameters(node, &tags, known);
        let declared = node
            .child_by_field_name("return_type")
            .map_or(0, |n| self.ty(n, !known));
        let result = tags
            .iter()
            .find(|(tag, _)| *tag == "return")
            .map(|(_, text)| text.as_str());
        let row = self.either(declared, result);
        if let Some(body) = node.child_by_field_name("body") {
            self.block(body);
        }
        self.env = outer;
        self.conditions = conditions;
        self.exits = exits;
        row
    }

    fn parameters(&mut self, node: Node<'_>, tags: &[(&str, String)], known: bool) {
        let hint = std::mem::take(&mut self.hint);
        let Some(list) = node.child_by_field_name("parameters") else {
            return;
        };
        for parameter in children(list) {
            let Some(name) = parameter.child_by_field_name("name") else {
                continue;
            };
            let name = self.text(name).trim_start_matches('&');
            let declared = parameter
                .child_by_field_name("type")
                .map_or(0, |n| self.ty(n, !known));
            let doc = tags
                .iter()
                .filter(|(tag, _)| *tag == "param")
                .find_map(|(_, text)| {
                    let (_, rest) = split_type(text);
                    let own = rest
                        .split_whitespace()
                        .next()?
                        .trim_start_matches(['.', '&']);
                    (own == name).then_some(text.as_str())
                });
            let mut row = self.either(declared, doc);
            if row == 0 && parameter.child_by_field_name("type").is_none() {
                row = hint;
            }
            if let Some(value) = parameter.child_by_field_name("default_value") {
                self.visit(value);
            }
            if parameter.kind() == "property_promotion_parameter" {
                if let Some(class) = self.class {
                    let own = tags_var(doc_of(self, parameter));
                    if let Some(text) = own {
                        row = self.either(row, Some(&text));
                    }
                    self.classes[class]["f"][name.trim_start_matches('$')] = row.into();
                }
            }
            if parameter.kind() == "variadic_parameter" {
                row = self.array(row);
            }
            self.env.insert(name.to_owned(), row);
        }
    }

    // Statements

    /// Visit statements. True if the end cannot be reached.
    fn block(&mut self, node: Node<'_>) -> bool {
        let mut ends = false;
        for statement in children(node) {
            ends |= self.statement(statement);
        }
        ends
    }

    /// Types that a doc comment in front of a statement gives to variables.
    fn declared(&mut self, node: Node<'_>) {
        let doc = doc_of(self, node);
        if !doc.contains("@var") && !doc.contains("-var") {
            return;
        }
        for (tag, text) in tags(doc) {
            if tag != "var" {
                continue;
            }
            let (ty, rest) = split_type(&text);
            let name = rest
                .split_whitespace()
                .next()
                .filter(|n| n.starts_with('$'))
                .map(str::to_owned)
                .or_else(|| {
                    let inner = node
                        .named_child(0)
                        .filter(|n| n.kind() == "assignment_expression")?;
                    Some(self.text(inner.child_by_field_name("left")?).to_owned())
                });
            if let Some(name) = name {
                let row = self.doc(ty);
                self.env.insert(name, row);
            }
        }
    }

    fn join(&mut self, other: Env) {
        let own = std::mem::take(&mut self.env);
        let mut joined = Env::new();
        for (name, &row) in &own {
            let row = match other.get(name) {
                Some(&more) if more == row => row,
                Some(&more) => self.union(vec![row, more]),
                // A property has its declared type on the other path.
                None if name.contains(['>', ':']) => continue,
                None => row,
            };
            joined.insert(name.clone(), row);
        }
        for (name, row) in other {
            if !own.contains_key(&name) && !name.contains(['>', ':']) {
                joined.insert(name, row);
            }
        }
        self.env = joined;
    }

    /// Go back to `before`, but keep what was assigned since `narrowed`.
    fn leave(&mut self, before: Env, narrowed: &Env) {
        let after = std::mem::replace(&mut self.env, before);
        for (name, row) in after {
            if narrowed.get(&name) != Some(&row) {
                let row = match self.env.get(&name) {
                    Some(&old) => self.union(vec![old, row]),
                    None => row,
                };
                self.env.insert(name, row);
            }
        }
    }

    /// Names that a loop assigns.
    fn assigned(&self, node: Node<'_>, found: &mut HashSet<String>) {
        let target = match node.kind() {
            "assignment_expression" | "augmented_assignment_expression" => {
                node.child_by_field_name("left")
            }
            "foreach_statement" => children(node).into_iter().nth(1),
            "anonymous_function" | "class_declaration" | "function_definition" => return,
            _ => None,
        };
        if let Some(target) = target {
            let mut pending = vec![target];
            while let Some(next) = pending.pop() {
                if matches!(next.kind(), "variable_name" | "member_access_expression") {
                    found.insert(self.text(next).to_owned());
                } else {
                    pending.extend(children(next));
                }
            }
        }
        for inner in children(node) {
            self.assigned(inner, found);
        }
    }

    /// Visit a loop. A variable that the body assigns can already have the later
    /// type at the start, so its row is completed after the visit.
    fn repeated(&mut self, node: Node<'_>, run: impl FnOnce(&mut Self)) {
        let mut names = HashSet::new();
        self.assigned(node, &mut names);
        let before = self.env.clone();
        let mut open = Vec::new();
        for name in names {
            match self.env.get(&name).copied() {
                Some(0) => {}
                Some(row) => {
                    let place = self.t.rows.len();
                    self.t.rows.push(json!(["L", row, row]));
                    self.env.insert(name.clone(), place);
                    open.push((name, place, row));
                }
                None if name.contains('>') => {
                    self.env.insert(name, 0);
                }
                None => {}
            }
        }
        self.exits.push(Vec::new());
        run(self);
        for env in self.exits.pop().unwrap_or_default() {
            self.join(env);
        }
        for (name, place, row) in open {
            let after = self.env.get(&name).copied().unwrap_or(0);
            if after != place {
                self.t.rows[place] = json!(["L", row, after]);
            }
        }
        self.join(before);
    }

    fn statement(&mut self, node: Node<'_>) -> bool {
        self.declared(node);
        match node.kind() {
            "namespace_definition" => {
                self.space = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n))
                    .to_owned();
                self.uses.clear();
                self.functions_used.clear();
                if let Some(body) = node.child_by_field_name("body") {
                    self.block(body);
                }
                false
            }
            "namespace_use_declaration" => {
                self.uses(node);
                false
            }
            "class_declaration"
            | "interface_declaration"
            | "trait_declaration"
            | "enum_declaration" => {
                self.class_like(node);
                false
            }
            "function_definition" => {
                let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)) else {
                    return false;
                };
                let (line, column) = self.t.position(node);
                let doc = doc_of(self, node);
                self.templates_of(doc, Some(node));
                let class = self.class.take();
                let owner = self.owner.replace((line, column));
                let conditional = self.conditions > 0;
                let row = self.callable(node, doc, true);
                self.owner = owner;
                self.class = class;
                self.templates.pop();
                let mut function = json!({"n":self.within(name), "l":[line, column], "t":row});
                if conditional {
                    function["if"] = true.into();
                }
                self.functions.push(function);
                false
            }
            "if_statement" => {
                self.conditions += 1;
                let ends = self.branches(node);
                self.conditions -= 1;
                ends
            }
            "foreach_statement" => {
                let parts = children(node);
                let range = parts.first().map_or(0, |n| self.visit(*n));
                let element = self.wrap("E", range);
                let body = node.child_by_field_name("body");
                self.repeated(node, |facts| {
                    if let Some(target) = parts.get(1).filter(|n| Some(**n) != body) {
                        if target.kind() == "pair" {
                            let pair = children(*target);
                            if let [key, value] = pair[..] {
                                facts.assign(key, 0);
                                facts.assign(value, element);
                            }
                        } else {
                            facts.assign(*target, element);
                        }
                        facts.declared(node);
                    }
                    if let Some(body) = body {
                        facts.statement(body);
                    }
                });
                false
            }
            "while_statement" | "for_statement" | "do_statement" => {
                self.repeated(node, |facts| {
                    for part in children(node) {
                        facts.statement(part);
                        if part.kind() == "parenthesized_expression" {
                            facts.narrow(part, true);
                        }
                    }
                });
                false
            }
            "switch_statement" => {
                if let Some(condition) = node.child_by_field_name("condition") {
                    self.visit(condition);
                }
                let before = self.env.clone();
                let truth = node
                    .child_by_field_name("condition")
                    .is_some_and(|n| self.text(n) == "(true)");
                let mut after: Vec<Env> = vec![before.clone()];
                self.exits.push(Vec::new());
                for case in node
                    .child_by_field_name("body")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    self.join(before.clone());
                    let mut ends = false;
                    let value = case.child_by_field_name("value").filter(|_| truth);
                    for part in children(case) {
                        ends |= self.statement(part);
                        if Some(part) == value {
                            self.narrow(part, true);
                        }
                    }
                    after.push(self.env.clone());
                    if ends {
                        self.env = before.clone();
                    }
                }
                after.extend(self.exits.pop().unwrap_or_default());
                for env in after {
                    self.join(env);
                }
                false
            }
            "try_statement" => {
                let before = self.env.clone();
                let mut ends = node
                    .child_by_field_name("body")
                    .is_some_and(|n| self.statement(n));
                let after = self.env.clone();
                let mut open = if ends { None } else { Some(after.clone()) };
                for clause in children(node) {
                    if clause.kind() == "catch_clause" {
                        self.env = before.clone();
                        self.join(after.clone());
                        let row = clause
                            .child_by_field_name("type")
                            .map_or(0, |n| self.ty(n, true));
                        if let Some(name) = clause.child_by_field_name("name") {
                            self.env.insert(self.t.text(name).to_owned(), row);
                        }
                        if !clause
                            .child_by_field_name("body")
                            .is_some_and(|n| self.statement(n))
                        {
                            ends = false;
                            if let Some(env) = open.take() {
                                self.join(env);
                            }
                            open = Some(self.env.clone());
                        }
                    }
                }
                self.env = open.unwrap_or(after);
                if let Some(last) = child(node, "finally_clause") {
                    ends |= last
                        .child_by_field_name("body")
                        .is_some_and(|n| self.statement(n));
                }
                ends
            }
            "return_statement" | "break_statement" | "continue_statement" | "exit_statement" => {
                for inner in children(node) {
                    self.visit(inner);
                }
                if matches!(node.kind(), "break_statement" | "continue_statement") {
                    if let Some(exits) = self.exits.last_mut() {
                        exits.push(self.env.clone());
                    }
                }
                true
            }
            "expression_statement" => {
                for inner in children(node) {
                    self.visit(inner);
                    self.asserts(inner);
                }
                self.declared(node);
                child(node, "throw_expression").is_some() || child(node, "exit_statement").is_some()
            }
            "compound_statement" | "else_clause" | "colon_block" | "declaration_list"
            | "declare_statement" => self.block(node),
            "global_declaration" => {
                for name in children(node) {
                    self.env.insert(self.t.text(name).to_owned(), 0);
                }
                false
            }
            "function_static_declaration" => {
                for part in children(node) {
                    if let Some(value) = part.child_by_field_name("value") {
                        self.visit(value);
                    }
                    if let Some(name) = part.child_by_field_name("name") {
                        self.env.insert(self.t.text(name).to_owned(), 0);
                    }
                }
                false
            }
            "const_declaration" => {
                for element in children(node) {
                    children(element).last().map(|n| self.visit(*n));
                }
                false
            }
            _ => {
                self.visit(node);
                false
            }
        }
    }

    fn branches(&mut self, node: Node<'_>) -> bool {
        let condition = node.child_by_field_name("condition");
        if let Some(condition) = condition {
            self.visit(condition);
        }
        let before = self.env.clone();
        if let Some(condition) = condition {
            self.narrow(condition, true);
        }
        let mut done: Vec<Env> = Vec::new();
        if !node
            .child_by_field_name("body")
            .is_some_and(|n| self.statement(n))
        {
            done.push(std::mem::take(&mut self.env));
        }
        self.env = before;
        if let Some(condition) = condition {
            self.narrow(condition, false);
        }
        let mut cursor = node.walk();
        let others: Vec<_> = node
            .children_by_field_name("alternative", &mut cursor)
            .collect();
        let mut fall = true;
        for other in others {
            if other.kind() == "else_if_clause" {
                let condition = other.child_by_field_name("condition");
                if let Some(condition) = condition {
                    self.visit(condition);
                }
                let before = self.env.clone();
                if let Some(condition) = condition {
                    self.narrow(condition, true);
                }
                if !other
                    .child_by_field_name("body")
                    .is_some_and(|n| self.statement(n))
                {
                    done.push(std::mem::take(&mut self.env));
                }
                self.env = before;
                if let Some(condition) = condition {
                    self.narrow(condition, false);
                }
            } else {
                fall = !self.statement(other);
            }
        }
        if fall {
            done.push(std::mem::take(&mut self.env));
        }
        let mut done = done.into_iter();
        let Some(first) = done.next() else {
            return true;
        };
        self.env = first;
        for env in done {
            self.join(env);
        }
        false
    }

    /// `assert($x instanceof A)`.
    fn asserts(&mut self, node: Node<'_>) {
        if node.kind() == "function_call_expression"
            && node
                .child_by_field_name("function")
                .is_some_and(|n| self.text(n).trim_start_matches('\\') == "assert")
        {
            let list = node
                .child_by_field_name("arguments")
                .map(children)
                .unwrap_or_default();
            if let Some(first) = list.first().and_then(|n| n.named_child(0)) {
                self.narrow(first, true);
            }
        }
    }

    /// Use what a condition says about types. Its parts were visited before, and
    /// a second visit only reads types, because sites are reserved once.
    fn narrow(&mut self, node: Node<'_>, holds: bool) {
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = children(node).first() {
                    self.narrow(*inner, holds);
                }
            }
            "unary_op_expression" if self.text(node).starts_with('!') => {
                if let Some(inner) = node.child_by_field_name("argument") {
                    self.narrow(inner, !holds);
                }
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return;
                };
                match node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n))
                {
                    "&&" | "and" if holds => {
                        self.narrow(left, true);
                        self.narrow(right, true);
                    }
                    "||" | "or" if !holds => {
                        self.narrow(left, false);
                        self.narrow(right, false);
                    }
                    "||" | "or" => {
                        // `$x instanceof A || $x instanceof B`
                        let before = self.env.clone();
                        self.narrow(left, true);
                        let first = std::mem::replace(&mut self.env, before);
                        self.narrow(right, true);
                        self.join(first);
                    }
                    operator if operator.eq_ignore_ascii_case("instanceof") => {
                        let target = if left.kind() == "parenthesized_expression" {
                            children(left)
                                .first()
                                .and_then(|n| n.child_by_field_name("left"))
                                .unwrap_or(left)
                        } else {
                            left
                        };
                        let key = self.text(target).to_owned();
                        if !matches!(right.kind(), "name" | "qualified_name" | "relative_scope") {
                            self.env.insert(key, 0);
                        } else if holds {
                            let mut row = self.class_row(self.t.text(right));
                            let old = self.visit(target);
                            if old > SCALAR && row > SCALAR && old != row {
                                row = self.t.add(json!(["N", old, row]));
                            }
                            self.env.insert(key, row);
                        } else if let Some(&row) = self.env.get(&key) {
                            // Remove the class from a union.
                            let own = self.class_row(self.t.text(right));
                            let left = self.t.rows[row][1]
                                .as_array()
                                .filter(|_| self.t.rows[row][0] == "U")
                                .map(|parts| {
                                    parts.iter().filter_map(Value::as_u64).map(|n| n as usize)
                                })
                                .map(|parts| parts.filter(|&n| n != own).collect::<Vec<_>>());
                            if let Some(parts) = left {
                                let row = self.union(parts);
                                self.env.insert(key, row);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // Expressions

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        if row <= SCALAR {
            0
        } else {
            self.t.add(json!([operation, row]))
        }
    }

    fn assign(&mut self, target: Node<'_>, row: usize) {
        if let Some(name) = self.text(target).strip_prefix("$this->") {
            self.assigned.entry(name.to_owned()).or_default().push(row);
        }
        match target.kind() {
            "variable_name" | "member_access_expression" | "scoped_property_access_expression" => {
                let name = self.text(target).to_owned();
                if target.kind() != "variable_name" {
                    self.visit(target);
                }
                // What is known about parts of the old value is gone.
                let part = [format!("{name}->"), format!("{name}[")];
                self.env
                    .retain(|key, _| !part.iter().any(|p| key.starts_with(p.as_str())));
                if row == 0 && target.kind() != "variable_name" {
                    self.env.remove(&name);
                } else {
                    self.env.insert(name, row);
                }
            }
            "list_literal" | "array_creation_expression" => {
                let element = self.wrap("E", row);
                for part in children(target) {
                    let place = children(part)
                        .last()
                        .copied()
                        .filter(|_| matches!(part.kind(), "array_element_initializer" | "pair"));
                    self.assign(place.unwrap_or(part), element);
                }
            }
            "subscript_expression" => {
                let parts = children(target);
                for part in &parts {
                    self.visit(*part);
                }
                let whole = self.text(target).to_owned();
                if let Some(base) = parts.first() {
                    let start = format!("{}[", self.text(*base));
                    self.env.retain(|key, _| !key.starts_with(&start));
                }
                // `$list[] = $x`
                if let Some(base) = parts.first().filter(|n| n.kind() == "variable_name") {
                    let name = self.text(*base).to_owned();
                    let old = self.env.get(&name).copied().unwrap_or(0);
                    if self.t.rows[old][0] == "C" {
                        return;
                    }
                    let old = if self.t.rows[old][0] == "L" { 0 } else { old };
                    let inner = if self.t.rows[old][0] == "A" {
                        self.t.rows[old][1].as_u64()
                    } else {
                        None
                    };
                    let new = match inner {
                        Some(inner) => {
                            let joined = self.union(vec![inner as usize, row]);
                            self.array(joined)
                        }
                        None if old == SCALAR => self.array(row),
                        None => 0,
                    };
                    self.env.insert(name, new);
                }
                if row > SCALAR && parts.len() > 1 {
                    self.env.insert(whole, row);
                }
            }
            "by_ref" | "reference_modifier" => {
                for part in children(target) {
                    self.assign(part, row);
                }
            }
            _ => {
                self.visit(target);
            }
        }
    }

    fn arguments(&mut self, node: Node<'_>) -> Vec<usize> {
        let list = child(node, "arguments").map(children).unwrap_or_default();
        list.into_iter()
            .map(|argument| match argument.kind() {
                "argument" => children(argument)
                    .into_iter()
                    .map(|n| self.visit(n))
                    .last()
                    .unwrap_or(0),
                _ => self.visit(argument),
            })
            .collect()
    }

    /// Arguments of a function. Some functions pass the elements of an array to
    /// a closure.
    fn called_back(&mut self, node: Node<'_>, name: &str) -> Vec<usize> {
        let (closure, list) = match name {
            "array_map" => (0, 1),
            "array_filter" | "array_walk" | "usort" | "uasort" | "array_find" | "array_any"
            | "array_all" => (1, 0),
            _ => return self.arguments(node),
        };
        let values: Vec<_> = child(node, "arguments").map(children).unwrap_or_default();
        let value = |at: usize| values.get(at).and_then(|n| n.named_child(0));
        let known = value(closure)
            .is_some_and(|n| matches!(n.kind(), "arrow_function" | "anonymous_function"));
        let hint = if known {
            value(list).map_or(0, |n| self.visit(n))
        } else {
            0
        };
        let mut rows = Vec::new();
        for (at, argument) in values.iter().enumerate() {
            self.hint = if at == closure {
                self.wrap("E", hint)
            } else {
                0
            };
            rows.push(
                children(*argument)
                    .into_iter()
                    .map(|n| self.visit(n))
                    .last()
                    .unwrap_or(0),
            );
        }
        self.hint = 0;
        rows
    }

    /// The class in front of `::`.
    fn scope(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "name" | "qualified_name" => self.ty(node, false),
            "relative_scope" => self.named(self.t.text(node)),
            _ => self.visit(node),
        }
    }

    /// `$this`, `self` and the like are not part of the name of a site.
    fn method(&mut self, node: Node<'_>, operation: &str, object: Node<'_>) -> usize {
        let name = node.child_by_field_name("name");
        let text = name
            .filter(|n| n.kind() == "name")
            .map_or("", |n| self.text(n));
        let nullsafe = node.kind().starts_with("nullsafe");
        let site = (!nullsafe).then(|| self.t.site(node, "calls", text));
        let row = if operation == "SM" {
            self.scope(object)
        } else {
            self.visit(object)
        };
        if let Some(name) = name.filter(|n| n.kind() != "name") {
            self.visit(name);
        }
        let arguments = self.arguments(node);
        if text.is_empty() || row <= SCALAR {
            return 0;
        }
        let own = self.t.add(json!([operation, row, text, arguments]));
        match site {
            Some(site) => self.t.fill(site, own),
            None => {
                let receiver = self.text(object).trim_start_matches('$');
                let name = if receiver == "this" {
                    text.to_owned()
                } else {
                    format!("{receiver}.{text}")
                };
                let place = self.t.position(node);
                self.added.push((self.owner, place, "calls", name, own));
            }
        }
        // A condition can say more about the result.
        self.env.get(self.t.text(node)).copied().unwrap_or(own)
    }

    fn function_row(&mut self, name: &str, arguments: &[usize]) -> usize {
        let lower = name.to_lowercase();
        if let Some(full) = name.strip_prefix('\\') {
            return self.t.add(json!(["F", full, null, arguments]));
        }
        if name.contains('\\') {
            let full = self.full(name);
            return self.t.add(json!(["F", full, null, arguments]));
        }
        if let Some(full) = self.functions_used.get(&lower) {
            return self.t.add(json!(["F", full, null, arguments]));
        }
        if self.space.is_empty() {
            self.t.add(json!(["F", name, null, arguments]))
        } else {
            self.t.add(json!(["F", self.within(name), name, arguments]))
        }
    }

    /// Visit an expression and return the row of its type.
    fn visit(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "variable_name" => self.env.get(self.t.text(node)).copied().unwrap_or(0),
            "parenthesized_expression"
            | "clone_expression"
            | "argument"
            | "reference_assignment"
            | "by_ref" => children(node)
                .into_iter()
                .map(|n| self.visit(n))
                .last()
                .unwrap_or(0),
            "assignment_expression" | "reference_assignment_expression" => {
                let (left, right) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                );
                let empty = right.is_some_and(|n| {
                    n.kind() == "array_creation_expression" && children(n).is_empty()
                });
                let row = right.map_or(0, |n| self.visit(n));
                if let Some(left) = left {
                    // An empty array gets its element type from later writes.
                    self.assign(left, if empty { SCALAR } else { row });
                }
                row
            }
            "augmented_assignment_expression" => {
                let row = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.visit(n));
                let Some(left) = node.child_by_field_name("left") else {
                    return 0;
                };
                let old = self.visit(left);
                let whole = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n));
                let row = if whole == "??=" {
                    self.union(vec![old, row])
                } else {
                    SCALAR
                };
                if left.kind() != "subscript_expression" {
                    self.assign(left, row);
                }
                row
            }
            "member_access_expression" | "nullsafe_member_access_expression" => {
                let row = node
                    .child_by_field_name("object")
                    .map_or(0, |n| self.visit(n));
                let Some(name) = node.child_by_field_name("name") else {
                    return 0;
                };
                if let Some(&known) = self.env.get(self.t.text(node)) {
                    return known;
                }
                if name.kind() != "name" {
                    self.visit(name);
                    return 0;
                }
                if row <= SCALAR {
                    return 0;
                }
                self.t.add(json!(["P", row, self.t.text(name)]))
            }
            "scoped_property_access_expression" => {
                let row = node
                    .child_by_field_name("scope")
                    .map_or(0, |n| self.scope(n));
                if let Some(&known) = self.env.get(self.t.text(node)) {
                    return known;
                }
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                if row <= SCALAR {
                    return 0;
                }
                self.t.add(json!(["P", row, name.trim_start_matches('$')]))
            }
            "class_constant_access_expression" => {
                let parts = children(node);
                let row = parts.first().map_or(0, |n| self.scope(*n));
                let name = parts.last().map_or("", |n| self.text(*n));
                if name == "class" {
                    return if row > SCALAR {
                        self.t.add(json!(["S", row]))
                    } else {
                        SCALAR
                    };
                }
                if row <= SCALAR {
                    return 0;
                }
                self.t.add(json!(["K", row, name]))
            }
            "member_call_expression" | "nullsafe_member_call_expression" => {
                match node.child_by_field_name("object") {
                    Some(object) => self.method(node, "M", object),
                    None => 0,
                }
            }
            "scoped_call_expression" => match node.child_by_field_name("scope") {
                Some(scope) => self.method(node, "SM", scope),
                None => 0,
            },
            "function_call_expression" => {
                let Some(function) = node.child_by_field_name("function") else {
                    return 0;
                };
                let named = matches!(function.kind(), "name" | "qualified_name");
                let text = self.text(function);
                let site = named.then(|| self.t.site(node, "calls", text));
                if !named {
                    self.visit(function);
                }
                let arguments = self.called_back(node, text.trim_start_matches('\\'));
                if text.trim_start_matches('\\') == "class_alias" {
                    if let Some(alias) = arguments.get(1).map(|&row| self.t.rows[row].clone()) {
                        let name = if alias[0] == "S" {
                            self.t.rows[alias[1].as_u64().unwrap_or_default() as usize][1].clone()
                        } else {
                            alias[1].clone()
                        };
                        self.aliases.push(json!([name, arguments[0]]));
                    }
                }
                if matches!(text.trim_start_matches('\\'), "extract" | "parse_str") {
                    self.env.retain(|name, _| name == "$this");
                }
                let Some(site) = site else { return 0 };
                let row = self.function_row(text, &arguments);
                self.t.fill(site, row);
                row
            }
            "object_creation_expression" => {
                let site = self.t.site(node, "new", "");
                if let Some(class) = child(node, "anonymous_class") {
                    self.arguments(class);
                    let index = self.class_like(class);
                    return self.t.add(json!(["self", index]));
                }
                let Some(name) = children(node).into_iter().find(|n| n.kind() != "arguments")
                else {
                    return 0;
                };
                let row = match name.kind() {
                    "name" | "qualified_name" | "relative_scope" => {
                        self.class_row(self.t.text(name))
                    }
                    _ => {
                        let row = self.visit(name);
                        self.wrap("O", row)
                    }
                };
                self.t.fill(site, row);
                self.arguments(node);
                row
            }
            "conditional_expression" => {
                let condition = node.child_by_field_name("condition");
                let first = condition.map_or(0, |n| self.visit(n));
                let before = self.env.clone();
                if let Some(condition) = condition {
                    self.narrow(condition, true);
                }
                let first = node
                    .child_by_field_name("body")
                    .map_or(first, |n| self.visit(n));
                self.env = before.clone();
                if let Some(condition) = condition {
                    self.narrow(condition, false);
                }
                let second = node
                    .child_by_field_name("alternative")
                    .map_or(0, |n| self.visit(n));
                self.env = before;
                self.union(vec![first, second])
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return 0;
                };
                let first = self.visit(left);
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n));
                match operator {
                    "&&" | "and" | "||" | "or" => {
                        let before = self.env.clone();
                        self.narrow(left, matches!(operator, "&&" | "and"));
                        let narrowed = self.env.clone();
                        self.visit(right);
                        self.leave(before, &narrowed);
                        SCALAR
                    }
                    "??" => {
                        let second = self.visit(right);
                        self.union(vec![first, second])
                    }
                    _ if operator.eq_ignore_ascii_case("instanceof") => {
                        if matches!(right.kind(), "name" | "qualified_name") {
                            self.ty(right, true);
                        } else {
                            self.visit(right);
                        }
                        SCALAR
                    }
                    _ => {
                        self.visit(right);
                        SCALAR
                    }
                }
            }
            "subscript_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.visit(n)).collect();
                if let Some(&known) = self.env.get(self.t.text(node)) {
                    return known;
                }
                self.wrap("[]", rows.first().copied().unwrap_or(0))
            }
            "array_creation_expression" => {
                let mut rows = Vec::new();
                let elements = children(node);
                for element in &elements {
                    let parts = children(*element);
                    let last = parts.iter().map(|n| self.visit(*n)).last().unwrap_or(0);
                    rows.push(last);
                }
                self.pair(&elements, &rows);
                let row = self.union(rows);
                if row == SCALAR {
                    SCALAR
                } else {
                    self.array(row)
                }
            }
            "match_expression" => {
                if let Some(condition) = node.child_by_field_name("condition") {
                    self.visit(condition);
                }
                let truth = node
                    .child_by_field_name("condition")
                    .is_some_and(|n| self.text(n) == "(true)");
                let mut rows = Vec::new();
                for arm in node
                    .child_by_field_name("body")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    let before = self.env.clone();
                    if let Some(list) = arm.child_by_field_name("conditional_expressions") {
                        let conditions = children(list);
                        for condition in &conditions {
                            self.visit(*condition);
                        }
                        if let ([only], true) = (&conditions[..], truth) {
                            self.narrow(*only, true);
                        }
                    }
                    if let Some(value) = arm.child_by_field_name("return_expression") {
                        if value.kind() != "throw_expression" {
                            rows.push(self.visit(value));
                        } else {
                            self.visit(value);
                        }
                    }
                    self.env = before;
                }
                self.union(rows)
            }
            "anonymous_function" => {
                let outer = self.env.clone();
                let mut env = Env::new();
                let mut shared = Vec::new();
                if let Some(&this) = outer.get("$this") {
                    env.insert("$this".into(), this);
                }
                for used in child(node, "anonymous_function_use_clause")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    let name = self.text(used).trim_start_matches('&');
                    if let Some(&row) = outer.get(name) {
                        env.insert(name.to_owned(), row);
                        if used.kind() != "variable_name" {
                            shared.push(name.to_owned());
                        }
                    }
                }
                self.env = env;
                self.parameters(node, &[], false);
                if let Some(ty) = node.child_by_field_name("return_type") {
                    self.ty(ty, true);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.block(body);
                }
                let inner = std::mem::replace(&mut self.env, outer);
                for used in shared {
                    // The closure can have assigned the variable.
                    let (old, new) = (self.env.get(&used).copied(), inner.get(&used).copied());
                    if let (Some(old), Some(new)) = (old, new) {
                        let row = self.union(vec![old, new]);
                        self.env.insert(used, row);
                    }
                }
                self.t.add(json!(["C", "Closure"]))
            }
            "arrow_function" => {
                let outer = self.env.clone();
                self.parameters(node, &[], false);
                if let Some(ty) = node.child_by_field_name("return_type") {
                    self.ty(ty, true);
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.visit(body);
                }
                self.env = outer;
                self.t.add(json!(["C", "Closure"]))
            }
            "string" | "encapsed_string" => {
                for inner in children(node) {
                    self.visit(inner);
                }
                // The name of a function as a value.
                let text = self.text(node).trim_matches(['"', '\'']);
                if !text.is_empty() && !text.contains(|c: char| c != '_' && !c.is_alphanumeric()) {
                    let site = self.t.site(node, "value", text);
                    let row = self.t.add(json!(["F", text, null, []]));
                    self.t.fill(site, row);
                } else if let Some((class, method)) = text.split_once("::") {
                    let row = self.t.add(json!(["C", class.trim_start_matches('\\')]));
                    let row = self.t.add(json!(["SM", row, method]));
                    let site = self.t.site(node, "value", method);
                    self.t.fill(site, row);
                } else if text.contains('\\') {
                    let name = text.trim_start_matches('\\');
                    let row = self.t.add(json!(["F", name, null, []]));
                    let site = self.t.site(node, "value", "");
                    self.t.fill(site, row);
                    return self.t.add(json!(["Q", name.replace("\\\\", "\\")]));
                }
                SCALAR
            }
            "cast_expression" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.visit(value);
                }
                let kind = node
                    .child_by_field_name("type")
                    .map_or("", |n| self.text(n));
                if matches!(kind, "array" | "object") {
                    0
                } else {
                    SCALAR
                }
            }
            "integer"
            | "float"
            | "boolean"
            | "null"
            | "heredoc"
            | "nowdoc"
            | "unary_op_expression"
            | "update_expression"
            | "print_intrinsic" => {
                for inner in children(node) {
                    self.visit(inner);
                }
                SCALAR
            }
            "class_declaration"
            | "function_definition"
            | "compound_statement"
            | "if_statement"
            | "return_statement"
            | "expression_statement"
            | "interface_declaration"
            | "trait_declaration" => {
                self.statement(node);
                0
            }
            _ => {
                for inner in children(node) {
                    self.visit(inner);
                }
                0
            }
        }
    }

    /// `[$object, 'method']`
    fn pair(&mut self, elements: &[Node<'_>], rows: &[usize]) {
        let [first, second] = elements else { return };
        let Some(name) = second
            .named_child(0)
            .filter(|n| matches!(n.kind(), "string" | "encapsed_string"))
        else {
            return;
        };
        if first.named_child_count() != 1 {
            return;
        }
        let row = rows[0];
        let object = if self.t.rows[row][0] == "S" {
            self.t.rows[row][1].as_u64().unwrap_or_default() as usize
        } else {
            row
        };
        if object <= SCALAR {
            return;
        }
        let text = self.text(name).trim_matches(['"', '\'']);
        // The string also reads as a function name, so this row replaces it.
        let own = self.t.add(json!(["M", object, text]));
        self.t.replace(name, "value", own);
    }
}

fn tags_var(doc: &str) -> Option<String> {
    tags(doc)
        .into_iter()
        .find(|(tag, _)| *tag == "var")
        .map(|(_, text)| text)
}
