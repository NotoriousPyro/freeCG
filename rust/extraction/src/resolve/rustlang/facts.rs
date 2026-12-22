// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts for the resolver, read from the syntax tree of one file.
//!
//! `file["rust"]` holds four tables whose rows refer to each other by index:
//! - `scopes`: `p` parent, `m` set on modules, `gen` generic parameters with
//!   their bounds, `self` type of an impl, `trait` definition of a trait body,
//!   `use` rows of (name, path, public), `glob` rows of (path, public) and `def`.
//! - `defs`: `n` name, `k` kind, `l` line and column of the graph node, `pub`,
//!   `s` own scope and per kind signature, fields, variants or aliased type.
//! - `impls`: `s` scope, `t` self type, `r` trait, `fns` and associated types.
//! - `exprs`: types and expressions. The first element is the operation, see
//!   `Index::compute`. Row zero is unknown. Equal rows are shared, so a chain
//!   of local variables costs one row per step.
//!
//! Sites get `rust`, the row of the path or method call that they name. A place that no
//! reference names becomes one of `file["uses"]`.

use super::super::{nodes, uses::Uses};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

mod macros;

type Sites<'s> = HashMap<(u64, u64, &'static str), Vec<(&'s str, usize)>>;

#[derive(Default)]
struct Facts<'s> {
    src: &'s str,
    lines: Vec<usize>,
    exprs: Vec<Value>,
    seen: HashMap<String, usize>,
    scopes: Vec<Value>,
    defs: Vec<Value>,
    impls: Vec<Value>,
    /// Scope and definition that belong to an item node.
    owned: HashMap<usize, (usize, usize)>,
    scope: usize,
    env: Vec<(&'s str, usize)>,
    sites: Sites<'s>,
    /// Trees of macro arguments. `owned` tells nodes apart by their address.
    trees: Vec<tree_sitter::Tree>,
    /// Inside a macro that can give a bare name another meaning.
    loose: bool,
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk())
        .filter(|n| {
            !matches!(
                n.kind(),
                "line_comment" | "block_comment" | "attribute_item" | "inner_attribute_item"
            )
        })
        .collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// Whether a `self` parameter is written `&mut self`.
fn exclusive_self(parameter: Node<'_>) -> bool {
    let mut cursor = parameter.walk();
    let kinds: Vec<_> = parameter.children(&mut cursor).map(|n| n.kind()).collect();
    kinds.contains(&"&") && kinds.contains(&"mutable_specifier")
}

fn plain(name: &str) -> &str {
    name.strip_prefix("r#").unwrap_or(name)
}

/// Whether the name of a site ends with `own`, apart from generic arguments.
fn spells(name: &str, own: &str) -> bool {
    name.rmatch_indices(own).any(|(at, _)| {
        let tail = &name[at + own.len()..];
        !name[..at].ends_with(|c: char| c == '_' || c.is_alphanumeric())
            && (tail.is_empty() || tail.starts_with('<') || tail.starts_with("::<"))
    })
}

pub(crate) fn annotate(file: &mut Value, src: &str) {
    let mut parser = tree_sitter::Parser::new();
    let tree = codegraph_kernel::grammar_for("rust")
        .filter(|grammar| parser.set_language(grammar).is_ok())
        .and_then(|_| parser.parse(src, None));
    let Some(tree) = tree else { return };
    let mut facts = Facts {
        src,
        lines: std::iter::once(0)
            .chain(src.match_indices('\n').map(|(at, _)| at + 1))
            .collect(),
        exprs: vec![Value::Null],
        scopes: vec![json!({"m":true})],
        ..Facts::default()
    };
    facts.items(tree.root_node());
    let sites = std::mem::take(&mut facts.sites);
    let mut used: HashMap<_, usize> = HashMap::new();
    let mut taken = HashSet::new();
    for site in file["unresolvedReferences"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        let (Some(line), Some(column), Some(name)) = (
            site["line"].as_u64(),
            site["column"].as_u64(),
            site["referenceName"].as_str(),
        ) else {
            continue;
        };
        let kind = match site["referenceKind"].as_str() {
            Some("calls") => "calls",
            Some("instantiates") => "instantiates",
            Some("implements") => "implements",
            Some("references" | "extends") => "type",
            Some("function_ref") => "value",
            Some("imports") => "use",
            _ => continue,
        };
        // Chained calls share a position. Both walks visit the outer one first.
        let Some(rows) = sites.get(&(line, column, kind)) else {
            continue;
        };
        let nth = used.entry((line, column, name.to_owned())).or_default();
        let row = rows
            .iter()
            .enumerate()
            .filter(|(_, (own, _))| own.is_empty() || kind == "use" || spells(name, own))
            .nth(*nth);
        *nth += 1;
        if let Some((at, (_, row))) = row.filter(|(_, (_, row))| *row != 0) {
            site["rust"] = (*row).into();
            taken.insert((line, column, kind, at));
        }
    }
    let mut uses = Uses::new(file);
    let mut rest: Vec<_> = sites.into_iter().collect();
    rest.sort();
    for ((line, column, kind), rows) in rest {
        let reference = match kind {
            "calls" | "instantiates" => kind,
            "type" | "value" => "references",
            "use" => "imports",
            _ => continue,
        };
        for (at, (name, row)) in rows.into_iter().enumerate() {
            if row != 0 && !taken.contains(&(line, column, kind, at)) {
                uses.add(reference, name, &[("rust", row.into())], (line, column));
            }
        }
    }
    uses.finish(file);
    // Re-exports can be followed only while their file still has nodes.
    if nodes(file).next().is_some() {
        file["rust"] = json!({"scopes":facts.scopes, "defs":facts.defs,
                              "impls":facts.impls, "exprs":facts.exprs});
    }
}

impl<'s> Facts<'s> {
    /// Text of a node, empty for what `macros` adds around a fragment.
    fn text(&self, node: Node<'_>) -> &'s str {
        self.src.get(node.byte_range()).unwrap_or_default()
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
        let next = self.exprs.len();
        let index = *self.seen.entry(row.to_string()).or_insert(next);
        if index == next {
            self.exprs.push(row);
        }
        index
    }

    /// Reserve a site in visiting order. Its row is filled in later.
    fn site(
        &mut self,
        node: Node<'_>,
        kind: &'static str,
        name: &'s str,
    ) -> impl Fn(&mut Self, usize) {
        let (line, column) = self.position(node);
        let rows = self.sites.entry((line, column, kind)).or_default();
        let at = rows.len();
        rows.push((name, 0));
        move |facts, row| {
            if let Some(rows) = facts.sites.get_mut(&(line, column, kind)) {
                rows[at].1 = row;
            }
        }
    }

    fn open(&mut self, scope: Value) -> usize {
        let mut scope = scope;
        scope["p"] = self.scope.into();
        self.scopes.push(scope);
        self.scopes.len() - 1
    }

    fn within<T>(&mut self, scope: usize, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.scope, scope);
        let result = run(self);
        self.scope = outer;
        result
    }

    fn append(&mut self, scope: usize, key: &str, value: Value) {
        match self.scopes[scope][key].as_array_mut() {
            Some(list) => list.push(value),
            None => self.scopes[scope][key] = json!([value]),
        }
    }

    // Paths and types

    /// Path text without generic arguments, or None if it starts with a type.
    fn path(&self, node: Node<'_>) -> Option<String> {
        match node.kind() {
            "scoped_identifier" | "scoped_type_identifier" => {
                let name = plain(self.text(node.child_by_field_name("name")?));
                match node.child_by_field_name("path") {
                    Some(path) => Some(format!("{}::{name}", self.path(path)?)),
                    None => Some(format!("::{name}")),
                }
            }
            "generic_type" | "generic_type_with_turbofish" => {
                self.path(node.child_by_field_name("type")?)
            }
            "identifier" | "type_identifier" | "crate" | "self" | "super" => {
                Some(plain(self.text(node)).to_owned())
            }
            _ => None,
        }
    }

    fn named(&mut self, node: Node<'_>, arguments: Vec<usize>) -> usize {
        // `<T as Trait>::Name` and `Name::<T>::Other` keep their own type.
        if let Some(path) = node.child_by_field_name("path") {
            if matches!(path.kind(), "bracketed_type" | "generic_type") {
                let name = node.child_by_field_name("name").map(|n| self.text(n));
                let (owner, via) = self.qualifier(path);
                return self.add(json!(["Q", owner, name, via]));
            }
        }
        match self.path(node) {
            Some(path) => self.add(json!(["T", self.scope, path, arguments])),
            None => 0,
        }
    }

    /// Type and trait of a `<T as Trait>` prefix, or of a generic type prefix.
    fn qualifier(&mut self, path: Node<'_>) -> (usize, usize) {
        if path.kind() != "bracketed_type" {
            return (self.ty(path), 0);
        }
        match path.named_child(0) {
            Some(inner) if inner.kind() == "qualified_type" => {
                let owner = inner.child_by_field_name("type");
                let via = inner.child_by_field_name("alias");
                (
                    owner.map_or(0, |n| self.ty(n)),
                    via.map_or(0, |n| self.ty(n)),
                )
            }
            Some(inner) => (self.ty(inner), 0),
            None => (0, 0),
        }
    }

    /// Types in front of the last name of a path, as `Shape` in `Shape::Circle`.
    fn prefixes(&mut self, node: Node<'_>) {
        let Some(path) = node.child_by_field_name("path") else {
            return;
        };
        let name = match path.kind() {
            "scoped_identifier" | "scoped_type_identifier" => {
                self.prefixes(path);
                path.child_by_field_name("name")
            }
            "identifier" | "type_identifier" => Some(path),
            _ => None,
        };
        let Some(name) = name else { return };
        if self.text(name).starts_with(char::is_uppercase) {
            let row = self.named(path, vec![]);
            self.site(name, "type", self.text(name))(self, row);
        }
    }

    /// Row of a type. References are transparent.
    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" | "scoped_type_identifier" => {
                let row = self.named(node, vec![]);
                let name = node.child_by_field_name("name").unwrap_or(node);
                self.site(name, "type", self.text(name))(self, row);
                if let Some(path) = node.child_by_field_name("path") {
                    if path.kind() == "type_identifier" {
                        self.ty(path);
                    } else {
                        self.prefixes(node);
                    }
                }
                row
            }
            "generic_type" => {
                let mut arguments = Vec::new();
                for argument in node
                    .child_by_field_name("type_arguments")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    match argument.kind() {
                        "lifetime" | "block" => {}
                        // Only Iterator<Item = T> and friends have one.
                        "type_binding" => arguments.push(
                            argument
                                .child_by_field_name("type")
                                .map_or(0, |n| self.ty(n)),
                        ),
                        _ => arguments.push(self.ty(argument)),
                    }
                }
                let Some(name) = node.child_by_field_name("type") else {
                    return 0;
                };
                self.ty(name);
                self.named(name, arguments)
            }
            "primitive_type" => self.add(json!(["X", self.text(node), []])),
            "pointer_type" => {
                let target = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                self.add(json!(["X", "*", [target]]))
            }
            "reference_type" => node.child_by_field_name("type").map_or(0, |n| self.ty(n)),
            "array_type" => {
                if let Some(length) = node.child_by_field_name("length") {
                    self.expr(length);
                }
                let element = node
                    .child_by_field_name("element")
                    .map_or(0, |n| self.ty(n));
                self.add(json!(["X", "[]", [element]]))
            }
            "tuple_type" => {
                let types: Vec<_> = children(node).into_iter().map(|n| self.ty(n)).collect();
                self.add(json!(["(", types]))
            }
            "function_type" => {
                let types: Vec<_> = node
                    .child_by_field_name("parameters")
                    .map(children)
                    .into_iter()
                    .flatten()
                    .map(|n| self.ty(n.child_by_field_name("type").unwrap_or(n)))
                    .collect();
                let result = node
                    .child_by_field_name("return_type")
                    .map_or(0, |n| self.ty(n));
                self.add(json!(["K", types, result]))
            }
            "dynamic_type" | "abstract_type" => {
                node.child_by_field_name("trait").map_or(0, |n| self.ty(n))
            }
            "bounded_type" => {
                let types: Vec<_> = children(node)
                    .into_iter()
                    .filter(|n| n.kind() != "lifetime")
                    .map(|n| self.ty(n))
                    .collect();
                self.add(json!(["+", types]))
            }
            "higher_ranked_trait_bound" => {
                node.child_by_field_name("type").map_or(0, |n| self.ty(n))
            }
            _ => {
                for inner in children(node) {
                    self.ty(inner);
                }
                0
            }
        }
    }

    fn bounds(&mut self, node: Option<Node<'_>>) -> Vec<usize> {
        node.map(children)
            .into_iter()
            .flatten()
            .filter(|n| n.kind() != "lifetime")
            .map(|n| self.ty(n))
            .collect()
    }

    /// Open the scope of an item and declare its generic parameters there.
    fn generics(&mut self, node: Node<'_>) -> usize {
        let scope = self.open(json!({}));
        let mut list: Vec<(&str, Vec<usize>)> = Vec::new();
        self.within(scope, |facts| {
            if let Some(parameters) = node.child_by_field_name("type_parameters") {
                for parameter in children(parameters) {
                    if let Some(name) = parameter.child_by_field_name("name") {
                        let bounds = facts.bounds(parameter.child_by_field_name("bounds"));
                        if matches!(parameter.kind(), "type_parameter" | "const_parameter") {
                            list.push((facts.text(name), bounds));
                        }
                    }
                }
            }
            for predicate in child(node, "where_clause")
                .map(children)
                .into_iter()
                .flatten()
            {
                let bounds = facts.bounds(predicate.child_by_field_name("bounds"));
                if let Some(left) = predicate.child_by_field_name("left") {
                    let left = facts.text(left);
                    if let Some(entry) = list.iter_mut().find(|(name, _)| *name == left) {
                        entry.1.extend(bounds);
                    }
                }
            }
        });
        if !list.is_empty() {
            self.scopes[scope]["gen"] = json!(list);
        }
        scope
    }

    // Declarations

    fn define(&mut self, node: Node<'_>, at: Node<'_>, kind: &str, mut def: Value) -> usize {
        let name = node
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let (line, column) = self.position(at);
        def["n"] = plain(name).into();
        def["k"] = kind.into();
        def["l"] = json!([line, column]);
        if child(node, "visibility_modifier").is_some() {
            def["pub"] = true.into();
        }
        self.defs.push(def);
        self.defs.len() - 1
    }

    fn function(&mut self, node: Node<'_>) -> usize {
        let scope = self.generics(node);
        let def = self.within(scope, |facts| {
            let mut types = Vec::new();
            let (mut own, mut exclusive) = (false, false);
            for parameter in node
                .child_by_field_name("parameters")
                .map(children)
                .into_iter()
                .flatten()
            {
                match parameter.kind() {
                    "self_parameter" => {
                        own = true;
                        exclusive = exclusive_self(parameter);
                    }
                    "parameter" => {
                        let ty = parameter.child_by_field_name("type");
                        let mut row = ty.map_or(0, |n| facts.ty(n));
                        if ty.is_some_and(|n| child(n, "mutable_specifier").is_some()) {
                            let mut entry = facts.exprs[row].clone();
                            if ["T", "X", "+"].iter().any(|op| entry[0] == *op) {
                                // Marks a `&mut` place.
                                entry.as_array_mut().unwrap().push(true.into());
                                row = facts.add(entry);
                            }
                        }
                        if parameter
                            .child_by_field_name("pattern")
                            .is_some_and(|n| n.kind() == "self")
                        {
                            own = true;
                        } else {
                            types.push(row);
                        }
                    }
                    _ => {}
                }
            }
            let result = node
                .child_by_field_name("return_type")
                .map_or(0, |n| facts.ty(n));
            json!({"s":scope, "a":types, "r":result, "self":own, "mut":exclusive,
                   "body":node.child_by_field_name("body").is_some()})
        });
        let def = self.define(node, node, "fn", def);
        self.owned.insert(node.id(), (scope, def));
        def
    }

    fn fields(&mut self, body: Option<Node<'_>>) -> Value {
        let mut fields = json!({});
        let Some(body) = body else { return fields };
        if body.kind() == "field_declaration_list" {
            for field in children(body) {
                if let (Some(name), Some(ty)) = (
                    field.child_by_field_name("name"),
                    field.child_by_field_name("type"),
                ) {
                    fields[plain(self.text(name))] = self.ty(ty).into();
                }
            }
        } else {
            let types: Vec<_> = body
                .children_by_field_name("type", &mut body.walk())
                .collect();
            for (i, ty) in types.into_iter().enumerate() {
                fields[i.to_string()] = self.ty(ty).into();
            }
        }
        fields
    }

    /// Members of an impl or trait body.
    fn members(&mut self, body: Option<Node<'_>>) -> (Value, Value) {
        let (mut functions, mut types) = (json!([]), json!({}));
        for item in body.map(children).into_iter().flatten() {
            match item.kind() {
                "function_item" | "function_signature_item" => {
                    let def = self.function(item);
                    if let Some(list) = functions.as_array_mut() {
                        list.push(json!(def));
                    }
                }
                "type_item" => {
                    if let (Some(name), Some(ty)) = (
                        item.child_by_field_name("name"),
                        item.child_by_field_name("type"),
                    ) {
                        types[self.text(name)] = self.ty(ty).into();
                    }
                }
                _ => {}
            }
        }
        (functions, types)
    }

    fn declare(&mut self, node: Node<'_>) {
        let body = node.child_by_field_name("body");
        let def = match node.kind() {
            "function_item" | "function_signature_item" => self.function(node),
            "struct_item" | "union_item" => {
                let scope = self.generics(node);
                let fields = self.within(scope, |facts| facts.fields(body));
                let tuple = body.is_none_or(|b| b.kind() != "field_declaration_list");
                self.define(
                    node,
                    node,
                    "struct",
                    json!({"s":scope, "f":fields, "tuple":tuple}),
                )
            }
            "enum_item" => {
                let scope = self.generics(node);
                let mut variants = json!({});
                for variant in body.map(children).into_iter().flatten() {
                    let Some(name) = variant.child_by_field_name("name") else {
                        continue;
                    };
                    let (line, column) = self.position(variant);
                    let fields = self.within(scope, |facts| {
                        facts.fields(variant.child_by_field_name("body"))
                    });
                    variants[plain(self.text(name))] = json!({"l":[line, column], "f":fields});
                }
                self.define(node, node, "enum", json!({"s":scope, "v":variants}))
            }
            "type_item" => {
                let scope = self.generics(node);
                let row = self.within(scope, |facts| {
                    node.child_by_field_name("type").map_or(0, |n| facts.ty(n))
                });
                self.define(node, node, "alias", json!({"s":scope, "t":row}))
            }
            "const_item" | "static_item" => {
                let row = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                let name = node.child_by_field_name("name").unwrap_or(node);
                self.define(node, name, "const", json!({"t":row}))
            }
            "trait_item" => {
                let scope = self.generics(node);
                let def = self.define(node, node, "trait", json!({"s":scope}));
                self.scopes[scope]["trait"] = def.into();
                self.within(scope, |facts| {
                    let supers = facts.bounds(node.child_by_field_name("bounds"));
                    let (functions, _) = facts.members(body);
                    facts.defs[def]["sup"] = json!(supers);
                    facts.defs[def]["fns"] = functions;
                });
                self.owned.insert(node.id(), (scope, def));
                def
            }
            "impl_item" => {
                let scope = self.generics(node);
                self.owned.insert(node.id(), (scope, 0));
                self.within(scope, |facts| {
                    let ty = node.child_by_field_name("type");
                    let own = ty.map_or(0, |n| facts.ty(n));
                    let via = node.child_by_field_name("trait").map_or(0, |n| {
                        let row = facts.ty(n);
                        facts.site(n, "implements", "")(facts, row);
                        row
                    });
                    facts.scopes[scope]["self"] = own.into();
                    let (functions, types) = facts.members(body);
                    facts.scopes[scope]["impl"] = facts.impls.len().into();
                    let reference = ty.filter(|n| n.kind() == "reference_type");
                    let reference = reference.map(|n| child(n, "mutable_specifier").is_some());
                    // null for a plain type, false for `&T`, true for `&mut T`.
                    facts
                        .impls
                        .push(json!({"s":scope, "t":own, "r":via, "mut":reference,
                                            "fns":functions, "as":types}));
                });
                return;
            }
            "mod_item" => {
                let mut def = json!({});
                if body.is_some() {
                    let scope = self.open(json!({"m":true}));
                    def["s"] = scope.into();
                    self.owned.insert(node.id(), (scope, 0));
                } else {
                    let paths = self.path_attributes(node);
                    if !paths.is_empty() {
                        def["path"] = json!(paths);
                    }
                }
                self.define(node, node, "mod", def)
            }
            "foreign_mod_item" => {
                for item in body.map(children).into_iter().flatten() {
                    self.declare(item);
                }
                return;
            }
            "use_declaration" => {
                let public = child(node, "visibility_modifier").is_some();
                if let Some(argument) = node.child_by_field_name("argument") {
                    self.import(argument, "", public);
                }
                return;
            }
            _ => return,
        };
        self.append(self.scope, "def", def.into());
    }

    /// Files that `#[path = ".."]` or `#[cfg_attr(.., path = "..")]` name, with
    /// an empty path for the usual file if the attribute is conditional.
    fn path_attributes(&self, node: Node<'_>) -> Vec<&'s str> {
        let mut paths = Vec::new();
        let mut before = node.prev_named_sibling();
        while let Some(attribute) = before.filter(|n| n.kind() == "attribute_item") {
            let text = self.text(attribute).trim_start_matches(['#', '[', ' ']);
            if text.starts_with("path") || text.starts_with("cfg_attr") {
                let value = text.split_once("path").map(|(_, rest)| rest.trim_start());
                let value = value.and_then(|rest| rest.strip_prefix('='));
                if let Some(path) = value.and_then(|rest| rest.split('"').nth(1)) {
                    paths.push(path);
                    paths.extend(text.starts_with("cfg_attr").then_some(""));
                }
            }
            before = attribute.prev_named_sibling();
        }
        paths
    }

    fn import(&mut self, node: Node<'_>, prefix: &str, public: bool) {
        let full = |path: &str| {
            if prefix.is_empty() {
                path.to_owned()
            } else {
                format!("{prefix}::{path}")
            }
        };
        let bind = |facts: &mut Self, at: Node<'_>, alias: Option<&str>| {
            let Some(path) = facts.path(at).map(|path| full(&path)) else {
                return;
            };
            let path = path.strip_suffix("::self").unwrap_or(&path);
            let last = path.rsplit("::").next().unwrap_or(path);
            let row = facts.add(json!(["U", facts.scope, path]));
            let name = at.child_by_field_name("name").unwrap_or(at);
            facts.site(at, "use", facts.text(name))(facts, row);
            facts.append(
                facts.scope,
                "use",
                json!([alias.unwrap_or(last), path, public]),
            );
        };
        match node.kind() {
            "use_as_clause" => {
                if let (Some(path), Some(alias)) = (
                    node.child_by_field_name("path"),
                    node.child_by_field_name("alias"),
                ) {
                    bind(self, path, Some(plain(self.text(alias))));
                }
            }
            "use_wildcard" => {
                let path = node.named_child(0).and_then(|n| self.path(n));
                let path = path.map_or(prefix.to_owned(), |path| full(&path));
                self.append(self.scope, "glob", json!([path, public]));
            }
            "scoped_use_list" | "use_list" => {
                let path = node.child_by_field_name("path").and_then(|n| self.path(n));
                let path = path.map_or(prefix.to_owned(), |path| full(&path));
                let list = node.child_by_field_name("list").unwrap_or(node);
                for item in children(list) {
                    self.import(item, &path, public);
                }
            }
            _ => bind(self, node, None),
        }
    }

    // Bodies

    /// Declare every item of a container, then read the bodies.
    fn items(&mut self, node: Node<'_>) -> usize {
        for item in children(node) {
            self.declare(item);
        }
        let mut last = 0;
        for item in children(node) {
            last = self.expr(item);
        }
        last
    }

    fn block(&mut self, node: Node<'_>) -> usize {
        let depth = self.env.len();
        let nested = children(node)
            .iter()
            .any(|n| n.kind().ends_with("_item") || matches!(n.kind(), "use_declaration"));
        let last = if nested {
            let scope = self.open(json!({}));
            self.within(scope, |facts| facts.items(node))
        } else {
            children(node).into_iter().fold(0, |_, n| self.expr(n))
        };
        self.env.truncate(depth);
        last
    }

    fn body(&mut self, node: Node<'_>) {
        let Some(&(scope, def)) = self.owned.get(&node.id()) else {
            return;
        };
        let env = std::mem::take(&mut self.env);
        self.within(scope, |facts| {
            let types = facts.defs[def]["a"].clone();
            let mut types = types.as_array().into_iter().flatten();
            for parameter in node
                .child_by_field_name("parameters")
                .map(children)
                .into_iter()
                .flatten()
            {
                let pattern = parameter.child_by_field_name("pattern");
                if parameter.kind() == "self_parameter" {
                    let own = facts.add(json!(["T", scope, "Self", [], exclusive_self(parameter)]));
                    facts.env.push(("self", own));
                } else if let Some(pattern) = pattern.filter(|n| n.kind() == "self") {
                    let own = parameter
                        .child_by_field_name("type")
                        .map_or(0, |n| facts.ty(n));
                    facts.env.push((facts.text(pattern), own));
                } else if let Some(pattern) = pattern {
                    let row = types.next().and_then(Value::as_u64).unwrap_or_default();
                    facts.bind(pattern, row as usize);
                }
            }
            if let Some(body) = node.child_by_field_name("body") {
                facts.block(body);
            }
        });
        self.env = env;
    }

    fn bind(&mut self, node: Node<'_>, row: usize) {
        match node.kind() {
            "identifier" | "shorthand_field_identifier" => {
                let name = self.text(node);
                // An uppercase name is a constant or a variant, not a binding.
                if !name.starts_with(char::is_uppercase) {
                    self.env.push((plain(name), row));
                } else if node.kind() == "identifier" {
                    self.mention(node);
                }
            }
            "mut_pattern" | "ref_pattern" | "reference_pattern" | "match_pattern" => {
                for inner in children(node) {
                    self.bind(inner, row);
                }
            }
            "captured_pattern" => {
                for inner in children(node) {
                    self.bind(inner, row);
                }
            }
            "tuple_pattern" => {
                let parts = children(node);
                let rest = parts
                    .iter()
                    .position(|n| n.kind() == "remaining_field_pattern");
                for (i, part) in parts.iter().enumerate() {
                    let known = row != 0 && rest.is_none_or(|rest| i < rest);
                    let row = if known {
                        self.add(json!(["#", row, i]))
                    } else {
                        0
                    };
                    self.bind(*part, row);
                }
            }
            "slice_pattern" => {
                let element = self.add(json!(["E", row]));
                for part in children(node) {
                    // `rest @ ..` is a slice, not an element.
                    let rest = part.kind() == "captured_pattern"
                        && child(part, "remaining_field_pattern").is_some();
                    self.bind(part, if rest { row } else { element });
                }
            }
            "or_pattern" => {
                // Every alternative binds the same names.
                for (i, part) in children(node).into_iter().enumerate() {
                    let depth = self.env.len();
                    self.bind(part, row);
                    if i != 0 {
                        self.env.truncate(depth);
                    }
                }
            }
            "tuple_struct_pattern" => {
                let Some(ty) = node.child_by_field_name("type") else {
                    return;
                };
                let path = self.path(ty).or_else(|| self.path(ty.named_child(0)?));
                self.mention(ty);
                let parts: Vec<_> = children(node).into_iter().filter(|n| *n != ty).collect();
                let rest = parts
                    .iter()
                    .position(|n| n.kind() == "remaining_field_pattern");
                for (i, part) in parts.iter().enumerate() {
                    let row = match &path {
                        Some(path) if rest.is_none_or(|rest| i < rest) => {
                            self.add(json!(["V", row, self.scope, path, i.to_string()]))
                        }
                        _ => 0,
                    };
                    self.bind(*part, row);
                }
            }
            "struct_pattern" => {
                let ty = node.child_by_field_name("type");
                if let Some(ty) = ty {
                    self.ty(ty);
                }
                let path = ty.and_then(|n| self.path(n));
                for part in children(node)
                    .into_iter()
                    .filter(|n| n.kind() == "field_pattern")
                {
                    let Some(name) = part.child_by_field_name("name") else {
                        continue;
                    };
                    let field = plain(self.text(name));
                    let row = match &path {
                        Some(path) => self.add(json!(["V", row, self.scope, path, field])),
                        None => 0,
                    };
                    self.bind(part.child_by_field_name("pattern").unwrap_or(name), row);
                }
            }
            "scoped_identifier" => {
                self.mention(node);
            }
            _ => {}
        }
    }

    /// A path that stands for a value or a constructor.
    fn mention(&mut self, node: Node<'_>) -> usize {
        let row = self.value(node);
        let name = node.child_by_field_name("name").unwrap_or(node);
        if !self.local(node) {
            self.site(name, "value", self.text(name))(self, row);
        }
        row
    }

    /// The pattern of a match arm with its condition.
    fn guarded(&mut self, pattern: Node<'_>, value: usize) {
        let condition = pattern.child_by_field_name("condition");
        for part in children(pattern) {
            if Some(part) != condition {
                self.bind(part, value);
            }
        }
        if let Some(condition) = condition {
            self.expr(condition);
        }
    }

    fn all(&mut self, node: Node<'_>) {
        for inner in children(node) {
            self.expr(inner);
        }
    }

    fn field(&mut self, node: Node<'_>, name: &str) -> usize {
        node.child_by_field_name(name).map_or(0, |n| self.expr(n))
    }

    /// Row of a callee or another value path.
    fn value(&mut self, node: Node<'_>) -> usize {
        if let Some(path) = node.child_by_field_name("path") {
            if matches!(path.kind(), "bracketed_type" | "generic_type") {
                let name = node.child_by_field_name("name").map(|n| self.text(n));
                let (owner, via) = self.qualifier(path);
                return self.add(json!(["Q", owner, name, via]));
            }
        }
        self.prefixes(node);
        let Some(path) = self.path(node) else {
            return 0;
        };
        match self.env.iter().rfind(|(name, _)| *name == path) {
            Some((_, row)) => *row,
            None => self.add(json!(["P", self.scope, path])),
        }
    }

    fn local(&self, node: Node<'_>) -> bool {
        node.kind() == "identifier" && {
            let name = plain(self.text(node));
            self.env.iter().any(|(own, _)| *own == name)
        }
    }

    /// Visit the arguments of a call. A closure learns its parameter types from
    /// `parameter(position in the call, index of the closure parameter)`.
    fn arguments(
        &mut self,
        node: Node<'_>,
        parameter: impl Fn(&mut Self, usize, usize, usize) -> usize,
    ) -> usize {
        let mut first = 0;
        for (i, argument) in node
            .child_by_field_name("arguments")
            .map(children)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let row = if argument.kind() == "closure_expression" {
                self.closure(argument, |facts, n| parameter(facts, i, n, first))
            } else {
                self.expr(argument)
            };
            if i == 0 {
                first = row;
            }
        }
        first
    }

    /// `list.push(item)` tells the elements of a list that started out empty.
    fn pushed(&mut self, callee: Node<'_>, item: usize) {
        let list = callee
            .child_by_field_name("value")
            .filter(|n| n.kind() == "identifier");
        let Some(name) = list.map(|n| plain(self.text(n))).filter(|_| item != 0) else {
            return;
        };
        if let Some(at) = self.env.iter().rposition(|(own, _)| *own == name) {
            let row = self.env[at].1;
            if self.exprs[row][0] != "<" {
                self.env[at].1 = self.add(json!(["<", row, item]));
            }
        }
    }

    fn closure(
        &mut self,
        node: Node<'_>,
        mut known: impl FnMut(&mut Self, usize) -> usize,
    ) -> usize {
        let depth = self.env.len();
        let mut types = Vec::new();
        for (i, parameter) in node
            .child_by_field_name("parameters")
            .map(children)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let pattern = parameter
                .child_by_field_name("pattern")
                .unwrap_or(parameter);
            let row = match parameter.child_by_field_name("type") {
                Some(ty) if parameter.kind() == "parameter" => self.ty(ty),
                _ => known(self, i),
            };
            types.push(row);
            self.bind(pattern, row);
        }
        let result = node
            .child_by_field_name("return_type")
            .map_or(0, |n| self.ty(n));
        let body = self.field(node, "body");
        self.env.truncate(depth);
        let result = if result == 0 { body } else { result };
        self.add(json!(["K", types, result]))
    }

    fn call(&mut self, node: Node<'_>) -> usize {
        let Some(mut callee) = node.child_by_field_name("function") else {
            return 0;
        };
        while callee.kind() == "parenthesized_expression" {
            match callee.named_child(0) {
                Some(inner) => callee = inner,
                None => return 0,
            }
        }
        let mut turbofish = 0;
        let inner = match callee.kind() {
            "generic_function" => callee.child_by_field_name("function").unwrap_or(callee),
            _ => callee,
        };
        if inner.kind() == "field_expression" {
            let Some(name) = inner.child_by_field_name("field").map(|n| self.text(n)) else {
                return 0;
            };
            let fill = self.site(node, "calls", plain(name));
            if let Some(list) = callee.child_by_field_name("type_arguments") {
                turbofish = children(list).into_iter().fold(0, |_, n| self.ty(n));
            }
            let receiver = self.field(inner, "value");
            let first = self.arguments(node, |facts, i, n, first| {
                facts.add(json!(["A", receiver, plain(name), i, n, first]))
            });
            // A site only needs the receiver. The type may need more.
            let method = self.add(json!(["M", receiver, plain(name), 0, 0]));
            fill(self, method);
            if matches!(name, "push" | "push_back" | "push_front" | "insert") {
                self.pushed(inner, first);
            }
            return self.add(json!(["M", receiver, plain(name), first, turbofish]));
        }
        if !matches!(inner.kind(), "identifier" | "scoped_identifier") {
            let row = self.expr(callee);
            self.arguments(node, |_, _, _, _| 0);
            return self.add(json!(["C", row, 0]));
        }
        let name = self.text(inner.child_by_field_name("name").unwrap_or(inner));
        let fill = self.site(node, "calls", plain(name));
        let row = self.value(inner);
        if let Some(list) = callee.child_by_field_name("type_arguments") {
            for ty in children(list) {
                self.ty(ty);
            }
        }
        let local = self.local(inner);
        let first = self.arguments(node, |facts, i, n, first| {
            facts.add(json!(["B", row, i, n, first]))
        });
        let result = self.add(json!(["C", row, first]));
        if !local {
            fill(self, result);
        }
        result
    }

    /// Visit an expression, statement or item and return the row of its type.
    fn expr(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "function_item" => {
                self.body(node);
                0
            }
            "impl_item" | "trait_item" => {
                let Some(&(scope, _)) = self.owned.get(&node.id()) else {
                    return 0;
                };
                let env = std::mem::take(&mut self.env);
                self.within(scope, |facts| {
                    if let Some(body) = node.child_by_field_name("body") {
                        facts.all(body);
                    }
                });
                self.env = env;
                0
            }
            "mod_item" => {
                if let (Some(&(scope, _)), Some(body)) =
                    (self.owned.get(&node.id()), node.child_by_field_name("body"))
                {
                    self.within(scope, |facts| facts.items(body));
                }
                0
            }
            "const_item" | "static_item" => {
                self.field(node, "value");
                0
            }
            "struct_item"
            | "enum_item"
            | "union_item"
            | "type_item"
            | "use_declaration"
            | "macro_definition"
            | "foreign_mod_item"
            | "function_signature_item"
            | "associated_type"
            | "visibility_modifier" => 0,
            "block" => self.block(node),
            "expression_statement" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                // Without a semicolon this is the value of the block.
                if self.text(node).ends_with(';') {
                    0
                } else {
                    row
                }
            }
            "let_declaration" => {
                let value = self.field(node, "value");
                let ty = node.child_by_field_name("type").map_or(0, |n| self.ty(n));
                self.field(node, "alternative");
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let row = match (ty, value) {
                        (0, row) | (row, 0) => row,
                        _ => self.add(json!(["=", ty, value])),
                    };
                    self.bind(pattern, row);
                }
                0
            }
            "let_condition" => {
                let value = self.field(node, "value");
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind(pattern, value);
                }
                0
            }
            "if_expression" => {
                let depth = self.env.len();
                self.field(node, "condition");
                let then = self.field(node, "consequence");
                self.env.truncate(depth);
                let other = node
                    .child_by_field_name("alternative")
                    .and_then(|n| n.named_child(0))
                    .map_or(0, |n| self.expr(n));
                self.add(json!(["|", [then, other]]))
            }
            "while_expression" => {
                let depth = self.env.len();
                self.field(node, "condition");
                self.field(node, "body");
                self.env.truncate(depth);
                0
            }
            "for_expression" => {
                let value = self.field(node, "value");
                let depth = self.env.len();
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    let row = self.add(json!(["E", value]));
                    self.bind(pattern, row);
                }
                self.field(node, "body");
                self.env.truncate(depth);
                0
            }
            "match_expression" => {
                let value = self.field(node, "value");
                let mut rows = Vec::new();
                for arm in node
                    .child_by_field_name("body")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    let depth = self.env.len();
                    if let Some(pattern) = arm.child_by_field_name("pattern") {
                        self.guarded(pattern, value);
                    }
                    rows.push(self.field(arm, "value"));
                    self.env.truncate(depth);
                }
                self.add(json!(["|", rows]))
            }
            "closure_expression" => self.closure(node, |_, _| 0),
            "call_expression" => self.call(node),
            "struct_expression" => {
                let Some(name) = node.child_by_field_name("name") else {
                    return 0;
                };
                let path = match name.kind() {
                    "generic_type_with_turbofish" => {
                        name.child_by_field_name("type").unwrap_or(name)
                    }
                    _ => name,
                };
                let last = path.child_by_field_name("name").unwrap_or(path);
                let fill = self.site(node, "instantiates", self.text(last));
                let row = self.named(path, vec![]);
                fill(self, row);
                self.prefixes(path);
                for field in node
                    .child_by_field_name("body")
                    .map(children)
                    .into_iter()
                    .flatten()
                {
                    if field.kind() == "field_initializer" {
                        self.field(field, "value");
                    } else {
                        self.all(field);
                    }
                }
                row
            }
            "field_expression" => {
                let value = self.field(node, "value");
                let name = node
                    .child_by_field_name("field")
                    .map(|n| plain(self.text(n)));
                self.add(json!(["F", value, name]))
            }
            "identifier" | "self" => {
                let row = self.value(node);
                if node.kind() != "self" && !self.loose && !self.local(node) {
                    self.site(node, "value", self.text(node))(self, row);
                }
                row
            }
            "scoped_identifier" => self.mention(node),
            "generic_function" => {
                if let Some(list) = node.child_by_field_name("type_arguments") {
                    for ty in children(list) {
                        self.ty(ty);
                    }
                }
                self.field(node, "function")
            }
            "reference_expression" => self.field(node, "value"),
            "await_expression" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                self.add(json!(["W", row]))
            }
            "parenthesized_expression" | "unsafe_block" | "async_block" | "else_clause" => {
                let mut last = 0;
                for inner in children(node) {
                    last = self.expr(inner);
                }
                last
            }
            "unary_expression" => {
                let (mut inner, mut stars) = (node, 0);
                while inner.kind() == "unary_expression" && self.text(inner).starts_with('*') {
                    match inner.named_child(0) {
                        Some(next) => inner = next,
                        None => return 0,
                    }
                    stars += 1;
                }
                if stars == 0 {
                    self.all(node);
                    return 0;
                }
                let row = self.expr(inner);
                self.add(json!(["D", row, stars]))
            }
            "try_expression" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                self.add(json!(["?", row]))
            }
            "index_expression" => {
                let rows: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| (n.kind(), self.expr(n)))
                    .collect();
                match rows.as_slice() {
                    [(_, row), ("range_expression", _)] => self.add(json!(["R", row])),
                    [(_, row), _] => self.add(json!(["I", row])),
                    _ => 0,
                }
            }
            "range_expression" => {
                self.all(node);
                self.add(json!(["X", "Range", []]))
            }
            "type_cast_expression" => {
                self.field(node, "value");
                node.child_by_field_name("type").map_or(0, |n| self.ty(n))
            }
            "tuple_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.expr(n)).collect();
                self.add(json!(["(", rows]))
            }
            "array_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.expr(n)).collect();
                let element = self.add(json!(["|", rows]));
                self.add(json!(["X", "[]", [element]]))
            }
            "string_literal" | "raw_string_literal" => self.add(json!(["X", "str", []])),
            "macro_invocation" => self.macro_call(node),
            "token_tree" => 0,
            _ => {
                self.all(node);
                0
            }
        }
    }
}
