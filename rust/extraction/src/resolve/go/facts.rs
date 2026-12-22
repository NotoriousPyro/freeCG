// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts for the resolver, read from the syntax tree of one file.
//!
//! `file["go"]` holds:
//! - `package`, `build` (the build constraint) and `imports` as (name, path),
//!   where an empty name stands for the package's own.
//! - `defs`: package-level declarations. `k` is `f`, `m`, `t` or `v`, `n` the
//!   name, `l` line and column of the graph node, `r` the row of the type or
//!   value, `g` type parameters, `on` the receiver type of a method.
//! - `rows`: types and expressions. The first element is the operation, see
//!   `Index::compute`. Row zero is unknown. Pointers are transparent and equal
//!   rows are shared.
//! - `bound`: names bound inside a declaration as (name, first line, last line).
//!
//! Sites get `go`, the row of the callee, type or value that they name. A place that no
//! reference names becomes one of `file["uses"]`.

use super::super::{nodes, uses::Uses};
use crate::value::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use tree_sitter::Node;

type Slot = (u64, u64, u8);

#[derive(Default)]
struct Facts<'s> {
    src: &'s str,
    lines: Vec<usize>,
    rows: Vec<Value>,
    seen: HashMap<String, usize>,
    defs: Vec<Value>,
    imports: Vec<Value>,
    env: Vec<(&'s str, usize)>,
    /// Lines of the enclosing package-level declaration.
    span: (usize, usize),
    bound: BTreeSet<(&'s str, usize, usize)>,
    /// Name, end and row of what starts at a site.
    sites: HashMap<Slot, Vec<(&'s str, usize, usize)>>,
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    node.children_by_field_name(name, &mut node.walk())
        .filter(|n| n.is_named())
        .collect()
}

/// Kind of slot that a reference points at.
fn slot(kind: &str) -> Option<u8> {
    Some(match kind {
        "calls" => b'c',
        "instantiates" => b'i',
        "references" | "extends" => b't',
        "function_ref" => b'v',
        _ => return None,
    })
}

/// `// +build` lines as one expression. Lines and commas join, spaces divide.
fn legacy(head: &str) -> String {
    let lines = head.lines().filter_map(|line| {
        let line = line.trim_start_matches("//").trim_start();
        let words = line.strip_prefix("+build ")?.split_whitespace();
        let words: Vec<_> = words.map(|w| w.replace(',', "&&")).collect();
        Some(format!("({})", words.join("||")))
    });
    lines.collect::<Vec<_>>().join("&&")
}

pub(crate) fn annotate(file: &mut Value, src: &str) {
    let mut parser = tree_sitter::Parser::new();
    let tree = codegraph_kernel::grammar_for("go")
        .filter(|grammar| parser.set_language(grammar).is_ok())
        .and_then(|_| parser.parse(src, None));
    let Some(tree) = tree else { return };
    let mut facts = Facts {
        src,
        lines: std::iter::once(0)
            .chain(src.match_indices('\n').map(|(at, _)| at + 1))
            .collect(),
        rows: vec![Value::Null],
        ..Facts::default()
    };
    let key = |site: &Value| {
        Some((
            site["line"].as_u64()?,
            site["column"].as_u64()?,
            slot(site["referenceKind"].as_str()?)?,
        ))
    };
    let root = tree.root_node();
    let clause = children(root)
        .into_iter()
        .find(|n| n.kind() == "package_clause");
    let Some(clause) = clause else { return };
    let Some(package) = clause.named_child(0).map(|n| facts.text(n)) else {
        return;
    };
    for item in children(root) {
        facts.span = (item.start_position().row + 1, item.end_position().row + 1);
        facts.declare(item);
    }
    // Chained calls share a start. Extraction reports the outer one first.
    for slots in facts.sites.values_mut() {
        slots.sort_by_key(|&(name, end, _)| (name, std::cmp::Reverse(end)));
        slots.dedup_by_key(|&mut (name, end, _)| (name, end));
    }
    let mut used: HashMap<(Slot, &str), usize> = HashMap::new();
    let mut taken = HashSet::new();
    let sites = file["unresolvedReferences"].as_array_mut();
    for site in sites.into_iter().flatten() {
        let Some(at) = key(site) else { continue };
        let name = site["referenceName"].as_str().unwrap_or_default();
        let name = name.split('[').next().unwrap_or(name);
        let name = name.rsplit('.').next().unwrap_or(name);
        let Some(slots) = facts.sites.get(&at) else {
            continue;
        };
        let named: Vec<_> = slots.iter().filter(|s| s.0 == name).collect();
        let Some(&&(name, _, _)) = named.first() else {
            continue;
        };
        let nth = used.entry((at, name)).or_default();
        if let Some((_, end, row)) = named.get(*nth).filter(|s| s.2 != 0) {
            site["go"] = (*row).into();
            taken.insert((at, name, *end));
        }
        *nth += 1;
    }
    if nodes(file).next().is_none() {
        return;
    }
    let mut uses = Uses::new(file);
    let mut rest: Vec<_> = facts.sites.iter().collect();
    rest.sort();
    for (&at, slots) in rest {
        let kind = match at.2 {
            b'c' => "calls",
            b'i' => "instantiates",
            _ => "references",
        };
        for &(name, end, row) in slots {
            // A variable has the row of its value.
            let own = matches!(at.2, b'c' | b'i') || facts.names(row, name);
            if row != 0 && own && !taken.contains(&(at, name, end)) {
                uses.add(kind, name, &[("go", row.into())], (at.0, at.1));
            }
        }
    }
    uses.finish(file);
    let head = &src[..clause.start_byte()];
    let modern = head
        .lines()
        .find_map(|line| line.strip_prefix("//go:build "));
    let build = modern.map_or_else(|| legacy(head), str::to_owned);
    file["go"] = json!({"package":package, "build":build, "imports":facts.imports,
        "defs":facts.defs, "rows":facts.rows, "bound":facts.bound});
}

impl<'s> Facts<'s> {
    fn text(&self, node: Node<'_>) -> &'s str {
        &self.src[node.byte_range()]
    }

    fn position(&self, node: Node<'_>) -> (u64, u64) {
        let row = node.start_position().row;
        let before = &self.src[self.lines[row]..node.start_byte()];
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.encode_utf16().count()
        };
        (row as u64 + 1, column as u64)
    }

    fn add(&mut self, row: Value) -> usize {
        let next = self.rows.len();
        let index = *self.seen.entry(row.to_string()).or_insert(next);
        if index == next {
            self.rows.push(row);
        }
        index
    }

    /// Whether a row is this name, not what a local name stands for.
    fn names(&self, row: usize, name: &str) -> bool {
        let row = &self.rows[row];
        row[0] == "N" && row[1] == name || row[0] == "S" && row[2] == name
    }

    fn site(&mut self, at: Node<'_>, kind: u8, name: Node<'_>, row: usize) {
        let (line, column) = self.position(at);
        let name = self.text(name);
        let slots = self.sites.entry((line, column, kind)).or_default();
        slots.push((name, at.end_byte(), row));
    }

    fn bind(&mut self, name: Node<'_>, mut row: usize) {
        let name = self.text(name);
        // A variable is not the function that it was set from.
        if ["N", "S", "I"].iter().any(|op| self.rows[row][0] == *op) {
            row = self.add(json!(["=", row]));
        }
        if name != "_" {
            self.env.push((name, row));
            self.bound.insert((name, self.span.0, self.span.1));
        }
    }

    fn scoped<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let depth = self.env.len();
        let result = run(self);
        self.env.truncate(depth);
        result
    }

    fn name(&mut self, node: Node<'_>) -> usize {
        let name = self.text(node);
        match self.env.iter().rev().find(|(own, _)| *own == name) {
            Some((_, row)) => *row,
            None => self.add(json!(["N", name])),
        }
    }

    fn value(&mut self, ty: usize) -> usize {
        if ty == 0 {
            return 0;
        }
        self.add(json!(["V", ty]))
    }

    // Declarations

    fn define(&mut self, kind: &str, at: Node<'_>, name: Node<'_>, mut def: Value) {
        def["k"] = kind.into();
        def["n"] = self.text(name).into();
        def["l"] = json!(self.position(at));
        self.defs.push(def);
    }

    fn declare(&mut self, node: Node<'_>) {
        match node.kind() {
            "import_declaration" => self.import(node),
            "function_declaration" | "method_declaration" => self.scoped(|f| f.function(node)),
            "var_declaration" | "const_declaration" => {
                self.variables(node, |facts, spec, at, name, row| {
                    let at = if at == 0 { spec } else { name };
                    facts.define("v", at, name, json!({"r":row}));
                });
            }
            "type_declaration" => {
                for spec in children(node) {
                    let Some(name) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    self.scoped(|facts| {
                        let generics = facts.generics(spec);
                        let row = spec.child_by_field_name("type").map_or(0, |n| facts.ty(n));
                        let alias = spec.kind() == "type_alias";
                        facts.define(
                            "t",
                            spec,
                            name,
                            json!({"r":row, "g":generics, "alias":alias}),
                        );
                    });
                }
            }
            _ => {
                self.scoped(|facts| facts.walk(node));
            }
        }
    }

    fn import(&mut self, node: Node<'_>) {
        for spec in children(node) {
            if spec.kind() == "import_spec_list" {
                self.import(spec);
            } else if let Some(path) = spec.child_by_field_name("path") {
                let path = self.text(path).trim_matches(['"', '`']);
                let name = spec
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                self.imports.push(json!([name, path]));
            }
        }
    }

    /// Bind the type parameters of a declaration.
    fn generics(&mut self, node: Node<'_>) -> Vec<usize> {
        let mut own = Vec::new();
        let mut constraints = Vec::new();
        for parameter in node
            .child_by_field_name("type_parameters")
            .map(children)
            .into_iter()
            .flatten()
        {
            for name in fields(parameter, "name") {
                let row = self.parameter(name);
                own.push(row);
                constraints.push((row, parameter.child_by_field_name("type")));
            }
        }
        let mut last = (0, 0);
        for (row, constraint) in constraints {
            let Some(constraint) = constraint else {
                continue;
            };
            if last.0 != constraint.id() {
                last = (constraint.id(), self.ty(constraint));
            }
            self.rows[row][3] = last.1.into();
        }
        own
    }

    fn parameter(&mut self, name: Node<'_>) -> usize {
        let row = self.add(json!(["P", self.text(name), name.start_byte(), 0]));
        self.bind(name, row);
        row
    }

    /// Row of a function type. Parameters and named results are bound.
    fn signature(&mut self, node: Node<'_>, bind: bool) -> usize {
        let mut variadic = false;
        let mut lists = [Vec::new(), Vec::new()];
        for (list, field) in lists.iter_mut().zip(["parameters", "result"]) {
            let Some(part) = node.child_by_field_name(field) else {
                continue;
            };
            if part.kind() != "parameter_list" {
                list.push(self.ty(part));
                continue;
            }
            for parameter in children(part) {
                let mut row = parameter
                    .child_by_field_name("type")
                    .map_or(0, |n| self.ty(n));
                if parameter.kind() == "variadic_parameter_declaration" {
                    variadic = true;
                    row = self.add(json!(["[]", row]));
                }
                let names = fields(parameter, "name");
                for _ in 0..names.len().max(1) {
                    list.push(row);
                }
                if bind {
                    let value = self.value(row);
                    for name in names {
                        self.bind(name, value);
                    }
                }
            }
        }
        let [parameters, results] = lists;
        self.add(json!(["fn", parameters, results, variadic]))
    }

    fn function(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mut def = json!({});
        if let Some(receiver) = node.child_by_field_name("receiver") {
            let Some(parameter) = children(receiver).into_iter().next() else {
                return;
            };
            let mut ty = parameter.child_by_field_name("type");
            while let Some(inner) =
                ty.filter(|n| matches!(n.kind(), "pointer_type" | "parenthesized_type"))
            {
                ty = inner.named_child(0);
            }
            let Some(mut ty) = ty else { return };
            let mut arguments = Vec::new();
            if ty.kind() == "generic_type" {
                for argument in ty
                    .child_by_field_name("type_arguments")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    let name = argument.named_child(0).unwrap_or(argument);
                    arguments.push(self.parameter(name));
                }
                ty = ty.child_by_field_name("type").unwrap_or(ty);
            }
            def["on"] = self.text(ty).into();
            def["g"] = json!(arguments);
            let mut row = self.add(json!(["N", self.text(ty)]));
            self.site(ty, b't', ty, row);
            if !arguments.is_empty() {
                row = self.add(json!(["I", row, arguments]));
            }
            let value = self.value(row);
            for name in fields(parameter, "name") {
                self.bind(name, value);
            }
        } else {
            def["g"] = json!(self.generics(node));
        }
        def["r"] = self.signature(node, true).into();
        let kind = if def["on"].is_string() { "m" } else { "f" };
        if let Some(body) = node.child_by_field_name("body") {
            self.walk(body);
        }
        self.define(kind, node, name, def);
    }

    /// Evaluate var and const specs and hand every name to `each`.
    fn variables(
        &mut self,
        node: Node<'_>,
        mut each: impl FnMut(&mut Self, Node<'_>, usize, Node<'_>, usize),
    ) {
        let mut specs = Vec::new();
        for child in children(node) {
            if child.kind() == "var_spec_list" {
                specs.extend(children(child));
            } else {
                specs.push(child);
            }
        }
        let mut last = 0;
        for spec in specs {
            let ty = spec.child_by_field_name("type").map(|n| self.ty(n));
            let values = spec.child_by_field_name("value");
            let names = fields(spec, "name");
            let mut rows = self.assigned(values, names.len());
            if let Some(ty) = ty {
                last = self.value(ty);
                rows = vec![last; names.len()];
            } else if values.is_none() {
                // A constant repeats the previous type.
                rows = vec![last; names.len()];
            } else {
                last = rows.first().copied().unwrap_or(0);
            }
            for (at, name) in names.into_iter().enumerate() {
                let row = rows.get(at).copied().unwrap_or(0);
                each(self, spec, at, name, row);
            }
        }
    }

    /// Rows for `count` names on the left of an expression list.
    fn assigned(&mut self, values: Option<Node<'_>>, count: usize) -> Vec<usize> {
        let values = values.map(children).unwrap_or_default();
        let rows: Vec<_> = values.into_iter().map(|n| self.walk(n)).collect();
        match rows[..] {
            [row] if count > 1 => {
                if self.rows[row][0] == "C" {
                    return (0..count).map(|i| self.add(json!(["#", row, i]))).collect();
                }
                // The second result of a lookup, assertion or receive is a bool.
                vec![row]
            }
            _ => rows,
        }
    }

    // Types

    fn list(&mut self, node: Option<Node<'_>>) -> Vec<usize> {
        let list = node.map(children).unwrap_or_default();
        list.into_iter().map(|n| self.ty(n)).collect()
    }

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" | "identifier" => {
                let row = self.name(node);
                self.site(node, b't', node, row);
                row
            }
            "qualified_type" => {
                let (Some(package), Some(name)) = (
                    node.child_by_field_name("package"),
                    node.child_by_field_name("name"),
                ) else {
                    return 0;
                };
                let package = self.name(package);
                let row = self.add(json!(["S", package, self.text(name)]));
                self.site(name, b't', name, row);
                row
            }
            "generic_type" => {
                let base = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let arguments = self.list(node.child_by_field_name("type_arguments"));
                self.add(json!(["I", base, arguments]))
            }
            "slice_type" | "array_type" | "implicit_length_array_type" => {
                if let Some(length) = node.child_by_field_name("length") {
                    self.walk(length);
                }
                let element = node
                    .child_by_field_name("element")
                    .map_or(0, |n| self.ty(n));
                self.add(json!(["[]", element]))
            }
            "map_type" => {
                let key = node.child_by_field_name("key").map_or(0, |n| self.ty(n));
                let value = node.child_by_field_name("value").map_or(0, |n| self.ty(n));
                self.add(json!(["map", key, value]))
            }
            "channel_type" => {
                let value = node.child_by_field_name("value").map_or(0, |n| self.ty(n));
                self.add(json!(["chan", value]))
            }
            "function_type" => self.signature(node, false),
            "struct_type" => self.structure(node),
            "interface_type" => {
                let (mut methods, mut embedded) = (json!({}), Vec::new());
                for item in children(node) {
                    if item.kind() == "method_elem" {
                        if let Some(name) = item.child_by_field_name("name") {
                            let row = self.signature(item, false);
                            let (line, column) = self.position(item);
                            methods[self.text(name)] = json!([line, column, row]);
                        }
                    } else {
                        embedded.push(self.ty(item));
                    }
                }
                self.add(json!(["if", methods, embedded]))
            }
            // A union has no methods of its own.
            "type_elem" | "type_constraint" => match self.list(Some(node))[..] {
                [only] => only,
                _ => 0,
            },
            "pointer_type" | "parenthesized_type" | "negated_type" => {
                self.list(Some(node)).first().copied().unwrap_or(0)
            }
            _ => self.walk(node),
        }
    }

    fn structure(&mut self, node: Node<'_>) -> usize {
        let (mut named, mut embedded) = (json!({}), Vec::new());
        for field in node
            .named_child(0)
            .map(children)
            .into_iter()
            .flatten()
            .filter(|n| n.kind() == "field_declaration")
        {
            let Some(ty) = field.child_by_field_name("type") else {
                continue;
            };
            let row = self.ty(ty);
            let names = fields(field, "name");
            if names.is_empty() {
                let base = ty.child_by_field_name("type").unwrap_or(ty);
                let name = base.child_by_field_name("name").unwrap_or(base);
                embedded.push(json!([self.text(name), row]));
            }
            for name in names {
                named[self.text(name)] = row.into();
            }
        }
        self.add(json!(["st", named, embedded]))
    }

    // Statements and expressions

    /// Visit a statement or expression. Expressions return their row.
    fn walk(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "identifier" => {
                let row = self.name(node);
                self.site(node, b'v', node, row);
                row
            }
            "selector_expression" => {
                let operand = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.walk(n));
                match node.child_by_field_name("field") {
                    Some(name) if operand != 0 => {
                        let row = self.add(json!(["S", operand, self.text(name)]));
                        self.site(name, b'v', name, row);
                        row
                    }
                    _ => 0,
                }
            }
            "call_expression" => self.call(node),
            "composite_literal" => {
                let row = node.child_by_field_name("type").map_or(0, |ty| {
                    let row = self.ty(ty);
                    let name = ty.child_by_field_name("name").unwrap_or(ty);
                    self.site(node, b'i', name, row);
                    row
                });
                if let Some(body) = node.child_by_field_name("body") {
                    self.walk(body);
                }
                self.value(row)
            }
            "keyed_element" => {
                // A bare key can be a field name.
                for (at, element) in children(node).into_iter().enumerate() {
                    let bare = element
                        .named_child(0)
                        .is_some_and(|n| n.kind() == "identifier");
                    if at != 0 || !bare {
                        self.walk(element);
                    }
                }
                0
            }
            "func_literal" => self.scoped(|facts| {
                let row = facts.signature(node, true);
                if let Some(body) = node.child_by_field_name("body") {
                    facts.walk(body);
                }
                facts.value(row)
            }),
            "index_expression" => {
                let operand = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.walk(n));
                let index = node
                    .child_by_field_name("index")
                    .map_or(0, |n| self.walk(n));
                self.add(json!(["I", operand, [index]]))
            }
            "type_instantiation_expression" => {
                let mut rows = self.list(Some(node));
                if rows.is_empty() {
                    return 0;
                }
                let base = rows.remove(0);
                self.add(json!(["I", base, rows]))
            }
            "type_assertion_expression" | "type_conversion_expression" => {
                let operand = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.walk(n));
                let row = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                // `F[T](x)` reads like a conversion.
                if self.rows[row][0] == "I" && node.kind() == "type_conversion_expression" {
                    return self.add(json!(["C", row, [operand]]));
                }
                self.value(row)
            }
            "slice_expression" | "parenthesized_expression" | "literal_element" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.walk(n)).collect();
                rows.first().copied().unwrap_or(0)
            }
            "unary_expression" => {
                let row = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.walk(n));
                match node.child_by_field_name("operator").map(|n| self.text(n)) {
                    Some("<-") => self.add(json!(["<-", row])),
                    _ => row,
                }
            }
            "binary_expression" => {
                let left = node.child_by_field_name("left").map_or(0, |n| self.walk(n));
                let right = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.walk(n));
                let operator = node.child_by_field_name("operator").map(|n| self.text(n));
                match operator {
                    Some("==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||") => 0,
                    // An untyped constant takes the type of the other side.
                    _ if self.rows[left][0] == "B" => right,
                    _ => left,
                }
            }
            "interpreted_string_literal" | "raw_string_literal" => self.add(json!(["B", "string"])),
            "int_literal" | "float_literal" | "imaginary_literal" | "rune_literal" => {
                self.add(json!(["B", "int"]))
            }
            "short_var_declaration" => {
                let left = node.child_by_field_name("left");
                let left = left.map(children).unwrap_or_default();
                let rows = self.assigned(node.child_by_field_name("right"), left.len());
                self.assign(left, &rows);
                0
            }
            "var_declaration" | "const_declaration" => {
                self.variables(node, |facts, _, _, name, row| facts.bind(name, row));
                0
            }
            "type_declaration" => {
                for spec in children(node) {
                    let Some(name) = spec.child_by_field_name("name") else {
                        continue;
                    };
                    self.bind(name, 0);
                    let row = self.scoped(|facts| {
                        facts.generics(spec);
                        spec.child_by_field_name("type").map_or(0, |n| facts.ty(n))
                    });
                    let row = self.add(json!(["L", row, spec.kind() == "type_alias"]));
                    self.env.push((self.text(name), row));
                }
                0
            }
            "for_statement" => {
                self.scoped(|facts| {
                    for part in children(node) {
                        if part.kind() == "range_clause" {
                            facts.range(part);
                        } else {
                            facts.walk(part);
                        }
                    }
                });
                0
            }
            "for_clause" => {
                for part in children(node) {
                    self.walk(part);
                }
                0
            }
            "type_switch_statement" => {
                self.scoped(|facts| facts.type_switch(node));
                0
            }
            "receive_statement" => {
                let row = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.walk(n));
                let left = node.child_by_field_name("left");
                let left = left.map(children).unwrap_or_default();
                let mut cursor = node.walk();
                if node.children(&mut cursor).any(|n| n.kind() == ":=") {
                    self.assign(left, &[row]);
                } else {
                    for target in left {
                        self.walk(target);
                    }
                }
                0
            }
            "block"
            | "if_statement"
            | "expression_switch_statement"
            | "expression_case"
            | "default_case"
            | "communication_case" => {
                self.scoped(|facts| {
                    for child in children(node) {
                        facts.walk(child);
                    }
                });
                0
            }
            "label_name" | "field_identifier" => 0,
            kind if kind.ends_with("_type") || kind == "type_identifier" => self.ty(node),
            _ => {
                for child in children(node) {
                    self.walk(child);
                }
                0
            }
        }
    }

    fn assign(&mut self, left: Vec<Node<'_>>, rows: &[usize]) {
        for (at, name) in left.into_iter().enumerate() {
            if name.kind() == "identifier" {
                self.bind(name, rows.get(at).copied().unwrap_or(0));
            }
        }
    }

    fn range(&mut self, node: Node<'_>) {
        let row = node
            .child_by_field_name("right")
            .map_or(0, |n| self.walk(n));
        let left = node.child_by_field_name("left");
        let left = left.map(children).unwrap_or_default();
        let mut cursor = node.walk();
        if node.children(&mut cursor).any(|n| n.kind() == ":=") {
            let rows = ["key", "each"].map(|op| self.add(json!([op, row])));
            self.assign(left, &rows);
        } else {
            for target in left {
                self.walk(target);
            }
        }
    }

    fn type_switch(&mut self, node: Node<'_>) {
        if let Some(first) = node.child_by_field_name("initializer") {
            self.walk(first);
        }
        let row = node
            .child_by_field_name("value")
            .map_or(0, |n| self.walk(n));
        let alias = node.child_by_field_name("alias");
        let alias = alias.and_then(|n| n.named_child(0));
        for case in children(node) {
            if !matches!(case.kind(), "type_case" | "default_case") {
                continue;
            }
            self.scoped(|facts| {
                let types = fields(case, "type");
                let rows: Vec<_> = types.iter().map(|n| facts.ty(*n)).collect();
                if let Some(alias) = alias {
                    let row = match rows[..] {
                        [only] => facts.value(only),
                        _ => row,
                    };
                    facts.bind(alias, row);
                }
                for part in children(case) {
                    if types.iter().all(|n| n.id() != part.id()) {
                        facts.walk(part);
                    }
                }
            });
        }
    }

    fn call(&mut self, node: Node<'_>) -> usize {
        let Some(function) = node.child_by_field_name("function") else {
            return 0;
        };
        let mut callee = self.walk(function);
        if let Some(arguments) = node.child_by_field_name("type_arguments") {
            let arguments = self.list(Some(arguments));
            callee = self.add(json!(["I", callee, arguments]));
        }
        let mut arguments = Vec::new();
        for argument in node
            .child_by_field_name("arguments")
            .map(children)
            .into_iter()
            .flatten()
        {
            arguments.push(self.walk(argument));
        }
        let mut name = function;
        loop {
            name = match name.kind() {
                "selector_expression" => match name.child_by_field_name("field") {
                    Some(field) => field,
                    None => break,
                },
                "index_expression" | "unary_expression" => {
                    match name.child_by_field_name("operand") {
                        Some(operand) => operand,
                        None => break,
                    }
                }
                "parenthesized_expression" | "type_instantiation_expression" => {
                    match name.named_child(0) {
                        Some(inner) => inner,
                        None => break,
                    }
                }
                _ => break,
            };
        }
        self.site(node, b'c', name, callee);
        if callee == 0 {
            return 0;
        }
        self.add(json!(["C", callee, arguments]))
    }
}
