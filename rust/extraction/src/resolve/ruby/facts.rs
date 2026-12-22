// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one Ruby file for the resolver.
//!
//! `file["ruby"]` holds:
//! - `scopes`: the file, classes, modules and blocks that define methods.
//!   `p` parent, `n` name as written, `k` kind, `l` line and column of the graph
//!   node, `sup` superclass, `inc`, `pre` and `ext` rows of mixins, `hook` rows
//!   that `included` extends the host with, `m` and `s` methods of instances and
//!   of the module itself, `al` and `sal` aliases, `c` constants with values,
//!   `iv` and `siv` types of instance variables.
//! - `types`: rows of expressions, see `Index::compute`.

use super::super::dynamic::table::{child, children, Table};
use super::super::{nodes, runtime};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::Node;

/// The row of nil and of results without a use. Row zero is unknown.
const NIL: usize = 1;

/// Row of a local variable, and the nesting where it was set.
type Env = BTreeMap<String, (usize, usize)>;
type Place = (u64, u64);

struct Facts<'s> {
    t: Table<'s>,
    scopes: Vec<Value>,
    scope: usize,
    /// Whether `self` is the module and not an instance.
    single: bool,
    /// `class << self`, or after `module_function`.
    own: bool,
    function: bool,
    /// In a block of a class body, which can run in an instance, as `before` does.
    inside: bool,
    /// Methods that blocks around define for themselves.
    local: HashMap<String, usize>,
    method: Option<String>,
    env: Env,
    depth: usize,
    returns: Vec<usize>,
    owner: Option<Place>,
    /// Constants and `super`: (owner, place, kind, name, row).
    uses: Vec<(Option<Place>, Place, &'static str, String, usize)>,
}

pub(crate) fn annotate(file: &mut Value, src: &str) {
    let mut parser = tree_sitter::Parser::new();
    let tree = codegraph_kernel::grammar_for("ruby")
        .filter(|grammar| parser.set_language(grammar).is_ok())
        .and_then(|_| parser.parse(src, None));
    let Some(tree) = tree else { return };
    let mut facts = Facts {
        t: Table::new(src),
        scopes: vec![json!({"k":"top"})],
        scope: 0,
        single: false,
        own: false,
        function: false,
        inside: false,
        local: HashMap::new(),
        method: None,
        env: Env::new(),
        depth: 0,
        returns: Vec::new(),
        owner: None,
        uses: Vec::new(),
    };
    facts.t.add(json!(["X"]));
    facts.body(tree.root_node());
    facts.finish(file);
    runtime::record(file, runtime::find(tree.root_node(), src, "ruby"));
}

fn push(value: &mut Value, key: &str, item: Value) {
    match value[key].as_array_mut() {
        Some(list) => list.push(item),
        None => value[key] = json!([item]),
    }
}

fn last(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

impl<'s> Facts<'s> {
    fn finish(mut self, file: &mut Value) {
        self.t.assign(file, "ruby", |kind| match kind {
            "calls" => "calls",
            "instantiates" => "new",
            "imports" | "function_ref" => "",
            _ => "type",
        });
        let mut seen: HashSet<(Place, &str, String)> = HashSet::new();
        for site in file["unresolvedReferences"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(place) = site["line"].as_u64().zip(site["column"].as_u64()) {
                let kind = if site["referenceKind"] == "calls" {
                    "calls"
                } else {
                    "references"
                };
                seen.insert((
                    place,
                    kind,
                    last(site["referenceName"].as_str().unwrap_or_default()).to_owned(),
                ));
            }
        }
        let mut ids = HashMap::new();
        let mut root = Value::Null;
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
        let mut added = Vec::new();
        for (owner, place, kind, name, row) in self.uses {
            if row == 0
                || seen.contains(&(place, kind, name.clone()))
                || !told.insert((owner, kind, name.clone(), row))
            {
                continue;
            }
            let from = owner.and_then(|place| ids.get(&place)).unwrap_or(&root);
            added.push(
                json!({"fromNodeId":from, "referenceName":name, "referenceKind":kind,
                              "line":place.0, "column":place.1, "ruby":row}),
            );
        }
        if let Some(list) = file["unresolvedReferences"].as_array_mut() {
            list.extend(added);
        }
        self.t.uses(file, "ruby", |kind| {
            Some(if kind == "calls" {
                "calls"
            } else {
                "references"
            })
        });
        file["ruby"] = json!({"scopes":self.scopes, "types":self.t.rows});
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.t.text(node)
    }

    fn union(&mut self, rows: Vec<usize>) -> usize {
        let mut parts: Vec<usize> = rows.into_iter().filter(|&row| row != NIL).collect();
        parts.sort_unstable();
        parts.dedup();
        match parts[..] {
            [] => NIL,
            [row] => row,
            _ if parts.contains(&0) => 0,
            _ => self.t.add(json!(["U", parts])),
        }
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        if row <= NIL {
            0
        } else {
            self.t.add(json!([operation, row]))
        }
    }

    fn me(&mut self) -> usize {
        self.t.add(json!(["self", self.scope, self.single]))
    }

    // Declarations

    /// Visit statements. Returns the row of the last one.
    fn body(&mut self, node: Node<'_>) -> usize {
        let mut row = NIL;
        for statement in children(node) {
            row = self.visit(statement);
        }
        row
    }

    /// Add a scope and visit its body with a new set of variables.
    fn enter(&mut self, scope: Value, body: Option<Node<'_>>, place: Option<Place>) -> usize {
        let index = self.scopes.len();
        self.scopes.push(scope);
        self.within(index, body, true, false, place);
        index
    }

    fn within(
        &mut self,
        index: usize,
        body: Option<Node<'_>>,
        single: bool,
        own: bool,
        place: Option<Place>,
    ) {
        let before = (self.scope, self.single, self.own, self.function, self.owner);
        let inside = std::mem::take(&mut self.inside);
        let env = std::mem::take(&mut self.env);
        let method = self.method.take();
        (self.scope, self.single, self.own, self.function) = (index, single, own, false);
        self.owner = place.or(self.owner);
        if let Some(body) = body {
            self.body(body);
        }
        (self.scope, self.single, self.own, self.function, self.owner) = before;
        self.inside = inside;
        self.env = env;
        self.method = method;
    }

    fn module(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mut scope = json!({"p":self.scope, "k":node.kind(), "n":self.text(name)});
        let (line, column) = self.t.position(node);
        scope["l"] = json!([line, column]);
        if name.kind() == "scope_resolution" {
            if let Some(outer) = name.child_by_field_name("scope") {
                self.visit(outer);
            }
        }
        if let Some(base) = node
            .child_by_field_name("superclass")
            .and_then(|n| n.named_child(0))
        {
            let owner = self.owner.replace((line, column));
            let site = self.t.site(base, "type", "");
            let row = self.visit(base);
            self.t.fill(site, row);
            self.owner = owner;
            // Ruby tells the superclass.
            self.operation(node, row, "inherited");
            scope["sup"] = row.into();
        }
        self.enter(
            scope,
            node.child_by_field_name("body"),
            Some((line, column)),
        );
    }

    /// Whether a method defined here belongs to the module itself.
    fn static_method(&self, object: Option<Node<'_>>) -> bool {
        self.own || object.is_some_and(|n| n.kind() == "self")
    }

    fn definition(&mut self, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name);
        let object = node.child_by_field_name("object");
        // In a block, `self` can be any object.
        let foreign = object.is_some_and(|n| {
            (n.kind() != "self" || self.inside)
                && (n.kind() == "self"
                    || self.scopes[self.scope]["n"].as_str().map(last) != Some(self.text(n)))
        });
        let single = self.static_method(object) || object.is_some() && !foreign;
        let place = self.t.position(node);
        let before = (self.single, self.function, self.depth, self.owner, self.own);
        let inside = std::mem::take(&mut self.inside);
        let env = std::mem::take(&mut self.env);
        let returns = std::mem::take(&mut self.returns);
        let method = self.method.replace(name.to_owned());
        (self.single, self.function, self.depth, self.owner, self.own) =
            (single, true, 0, Some(place), false);
        let scope = self.scope;
        if foreign {
            // `def object.name` runs with another object.
            self.scope = self.scopes.len();
            self.scopes.push(json!({"p":scope, "k":"block"}));
        }
        self.parameters(node.child_by_field_name("parameters"), &[]);
        let mut row = node
            .child_by_field_name("body")
            .map_or(NIL, |n| self.visit(n));
        let mut rows = std::mem::replace(&mut self.returns, returns);
        rows.push(row);
        if name != "initialize" {
            row = self.union(rows);
        }
        if single && name == "included" {
            self.hooks(node, scope);
        }
        self.scope = scope;
        (self.single, self.function, self.depth, self.owner, self.own) = before;
        self.inside = inside;
        self.env = env;
        self.method = method;
        if self.inside && object.is_none_or(|n| n.kind() == "self") {
            let method = self.t.add(json!(["L", place.0, place.1, row]));
            self.local.insert(name.to_owned(), method);
        }
        if !foreign {
            let value = json!({"l":[place.0, place.1], "t":row});
            self.declare(single, name, value);
        }
    }

    fn declare(&mut self, single: bool, name: &str, value: Value) {
        let place = &mut self.scopes[self.scope][if single { "s" } else { "m" }][name];
        // Two definitions in one body are alternatives, or the later one counts.
        if place.is_null() {
            *place = value;
        } else if value["l"].is_array() {
            *place = json!({"many":true, "t":0});
        }
    }

    /// `base.extend ClassMethods` in `included`.
    fn hooks(&mut self, node: Node<'_>, scope: usize) {
        let mut pending = vec![node];
        while let Some(next) = pending.pop() {
            pending.extend(children(next));
            if next.kind() != "call" {
                continue;
            }
            let method = next
                .child_by_field_name("method")
                .map_or("", |n| self.text(n));
            let values = next
                .child_by_field_name("arguments")
                .map(children)
                .unwrap_or_default();
            let (extend, values) = match (method, values.first().map(|n| self.text(*n))) {
                ("send", Some(":extend")) => (true, &values[1..]),
                ("send", Some(":include")) => (false, &values[1..]),
                ("extend", _) => (true, &values[..]),
                ("include", _) => (false, &values[..]),
                _ => continue,
            };
            for value in values {
                if matches!(value.kind(), "constant" | "scope_resolution") {
                    let row = self.t.add(json!(["C", scope, self.t.text(*value)]));
                    push(
                        &mut self.scopes[scope],
                        if extend { "hook" } else { "inc" },
                        row.into(),
                    );
                }
            }
        }
    }

    fn parameters(&mut self, list: Option<Node<'_>>, known: &[usize]) {
        for (at, parameter) in list
            .map(children)
            .unwrap_or_default()
            .into_iter()
            .enumerate()
        {
            let value = parameter.child_by_field_name("value");
            if let Some(value) = value {
                self.visit(value);
            }
            let names = match parameter.kind() {
                "identifier" => vec![parameter],
                "destructured_parameter" => children(parameter),
                _ => parameter.child_by_field_name("name").into_iter().collect(),
            };
            let row = known
                .get(at)
                .copied()
                .filter(|_| parameter.kind() == "identifier")
                .unwrap_or(0);
            for name in names {
                self.env
                    .insert(self.t.text(name).to_owned(), (row, self.depth));
            }
        }
    }

    // Statements

    fn set(&mut self, name: &str, row: usize) {
        match self.env.get(name).copied() {
            Some((old, depth)) if depth < self.depth => {
                let row = self.union(vec![old, row]);
                self.env.insert(name.to_owned(), (row, depth));
            }
            _ => {
                self.env.insert(name.to_owned(), (row, self.depth));
            }
        }
    }

    fn assign(&mut self, target: Node<'_>, row: usize) {
        let name = self.text(target);
        match target.kind() {
            "identifier" => self.set(name, row),
            "instance_variable" | "class_variable" => {
                let row = self.without(row, name);
                let list = if self.single && target.kind() == "instance_variable" {
                    "siv"
                } else {
                    "iv"
                };
                push(&mut self.scopes[self.scope][list], name, row.into());
                if self.inside && list == "siv" {
                    push(&mut self.scopes[self.scope]["iv"], name, row.into());
                }
            }
            "constant" => {
                let place = self.t.position(target);
                self.constant(name, row, place);
            }
            "left_assignment_list" | "destructured_left_assignment" => {
                for part in children(target) {
                    self.assign(part, 0);
                }
            }
            "element_reference" => {
                let rows: Vec<_> = children(target)
                    .into_iter()
                    .map(|n| self.visit(n))
                    .collect();
                if let Some(&object) = rows.first() {
                    self.operation(target, object, "[]=");
                }
            }
            "call" if target.child_by_field_name("receiver").is_some() => {
                let object = target
                    .child_by_field_name("receiver")
                    .map_or(0, |n| self.visit(n));
                let name = target
                    .child_by_field_name("method")
                    .map_or("", |n| self.text(n));
                let site = self.t.site(target, "calls", name);
                if target
                    .child_by_field_name("receiver")
                    .is_some_and(|n| n.kind() == "self")
                {
                    let list = if self.single { "siv" } else { "iv" };
                    push(
                        &mut self.scopes[self.scope][list],
                        &format!("@{name}"),
                        row.into(),
                    );
                }
                if object > NIL {
                    let row = self.t.add(json!(["M", object, format!("{name}=")]));
                    self.t.fill(site, row);
                }
            }
            "rest_assignment" => children(target).into_iter().for_each(|n| self.assign(n, 0)),
            _ => {
                self.visit(target);
            }
        }
    }

    /// Alternatives of a value apart from the variable that it is assigned to.
    fn without(&mut self, row: usize, name: &str) -> usize {
        let own = |facts: &Self, row: usize| {
            facts.t.rows[row][0] == "I" && facts.t.rows[row][3] == name
        };
        if own(self, row) {
            return NIL;
        }
        if self.t.rows[row][0] != "U" {
            return row;
        }
        let parts: Vec<_> = self.t.rows[row][1]
            .as_array()
            .into_iter()
            .flatten()
            .map(|n| n.as_u64().unwrap_or_default() as usize)
            .filter(|&n| !own(self, n))
            .collect();
        self.union(parts)
    }

    /// Report an operator that a class of the project can define.
    fn operation(&mut self, node: Node<'_>, object: usize, name: &'s str) -> usize {
        if object <= NIL {
            return 0;
        }
        let row = self.t.add(json!(["M", object, name]));
        if !matches!(self.t.rows[object][0].as_str(), Some("K" | "A")) {
            self.t.mark(node, "calls", name, row);
        }
        row
    }

    fn constant(&mut self, name: &str, row: usize, (line, column): Place) {
        let place = &mut self.scopes[self.scope]["c"][name];
        *place = if place.is_null() {
            json!({"l":[line, column], "t":row})
        } else {
            json!({"many":true, "t":0})
        };
    }

    /// Visit code that can run any number of times, or not at all.
    fn maybe<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.depth += 1;
        let result = run(self);
        self.depth -= 1;
        result
    }

    /// Variables that a loop or block assigns are unknown at its start.
    fn repeated<T>(&mut self, node: Node<'_>, run: impl FnOnce(&mut Self) -> T) -> T {
        let mut names = HashSet::new();
        let mut pending = vec![node];
        while let Some(next) = pending.pop() {
            pending.extend(children(next));
            if matches!(next.kind(), "assignment" | "operator_assignment") {
                if let Some(left) = next.child_by_field_name("left") {
                    names.insert(self.text(left));
                }
            }
        }
        let before = self.env.clone();
        self.depth += 1;
        for name in &names {
            if self.env.contains_key(*name) {
                self.env.insert((*name).to_owned(), (0, self.depth));
            }
        }
        let result = run(self);
        self.depth -= 1;
        for (name, (old, depth)) in before {
            if let Some((row, _)) = self
                .env
                .get(&name)
                .copied()
                .filter(|_| names.contains(name.as_str()))
            {
                let row = self.union(vec![old, row]);
                self.env.insert(name, (row, depth));
            }
        }
        result
    }

    /// `x.is_a?(A)` in a condition: variable and row.
    fn checked(&mut self, node: Node<'_>) -> Option<(&'s str, usize)> {
        if node.kind() == "binary"
            && matches!(
                node.child_by_field_name("operator").map(|n| self.text(n)),
                Some("&&" | "and")
            )
        {
            return self.checked(node.child_by_field_name("left")?);
        }
        let method = node.child_by_field_name("method").map(|n| self.text(n));
        let (object, class) = if matches!(method, Some("is_a?" | "kind_of?" | "instance_of?")) {
            (
                node.child_by_field_name("receiver")?,
                node.child_by_field_name("arguments")?.named_child(0)?,
            )
        } else {
            return None;
        };
        if object.kind() != "identifier" || !matches!(class.kind(), "constant" | "scope_resolution")
        {
            return None;
        }
        let row = self.t.add(json!(["C", self.scope, self.t.text(class)]));
        Some((self.text(object), self.t.add(json!(["N", row]))))
    }

    /// Visit code in which a variable has a certain type.
    fn knowing(
        &mut self,
        known: Option<(&'s str, usize)>,
        run: impl FnOnce(&mut Self) -> usize,
    ) -> usize {
        let Some((name, row)) = known else {
            return self.maybe(run);
        };
        let before = self.env.insert(name.to_owned(), (row, self.depth + 1));
        let result = self.maybe(run);
        let after = self.env.get(name).copied();
        match before {
            Some((old, depth)) => {
                let new = after
                    .filter(|(new, _)| *new != row)
                    .map_or(old, |(new, _)| self.union(vec![old, new]));
                self.env.insert(name.to_owned(), (new, depth));
            }
            None => {
                self.env.remove(name);
            }
        }
        result
    }

    // Expressions

    fn arguments(&mut self, node: Node<'_>) -> Vec<usize> {
        let list = node
            .child_by_field_name("arguments")
            .map(children)
            .unwrap_or_default();
        list.into_iter().map(|n| self.visit(n)).collect()
    }

    fn block(&mut self, node: Node<'_>, known: &[usize]) -> usize {
        let inside = self.inside || !self.function;
        let inside = std::mem::replace(&mut self.inside, inside);
        let local = self.local.clone();
        let outside: HashSet<String> = self.env.keys().cloned().collect();
        let row = self.repeated(node, |facts| {
            let parameters = node.child_by_field_name("parameters");
            // Parameters hide variables outside.
            let hidden: Vec<_> = parameters
                .map(children)
                .unwrap_or_default()
                .into_iter()
                .map(|n| n.child_by_field_name("name").unwrap_or(n))
                .map(|n| {
                    (
                        facts.text(n).to_owned(),
                        facts.env.get(facts.text(n)).copied(),
                    )
                })
                .collect();
            facts.parameters(parameters, known);
            let returns = std::mem::take(&mut facts.returns);
            let row = node
                .child_by_field_name("body")
                .map_or(NIL, |n| facts.body(n));
            let own = std::mem::replace(&mut facts.returns, returns);
            facts.returns.extend(own);
            for (name, old) in hidden {
                match old {
                    Some(old) => facts.env.insert(name, old),
                    None => facts.env.remove(&name),
                };
            }
            row
        });
        self.inside = inside;
        self.local = local;
        // A variable that starts in the block ends with it.
        self.env.retain(|name, _| outside.contains(name));
        row
    }

    /// Row of a call without a receiver.
    fn bare(&mut self, name: &str) -> usize {
        if let Some(&row) = self.local.get(name).filter(|_| self.inside) {
            return row;
        }
        self.t.add(if self.inside {
            json!(["B", self.scope, self.single, name, true])
        } else {
            json!(["B", self.scope, self.single, name])
        })
    }

    /// Whether a block defines methods outside of a method.
    fn defines(&self, block: Node<'_>) -> bool {
        !self.function
            && block
                .child_by_field_name("body")
                .is_some_and(|body| child(body, "method").is_some())
    }

    /// Mark each part of `A::B`.
    fn constants(&mut self, node: Node<'_>) {
        let name = node.child_by_field_name("name").unwrap_or(node);
        if matches!(node.kind(), "constant" | "scope_resolution") {
            let row = self.t.add(json!(["C", self.scope, self.t.text(node)]));
            self.t.mark(name, "references", self.t.text(name), row);
        }
        if let Some(outer) = node.child_by_field_name("scope") {
            self.constants(outer);
        }
    }

    fn call(&mut self, node: Node<'_>) -> usize {
        let receiver = node.child_by_field_name("receiver");
        let method = node.child_by_field_name("method");
        let block = node.child_by_field_name("block");
        let name = method.map_or("call", |n| self.text(n));
        if method.is_some_and(|n| n.kind() == "super") {
            return self.above(node, true);
        }
        let site = self.t.site(node, "calls", name);
        let new = (name == "new").then(|| self.t.site(node, "new", ""));
        let object = receiver.map(|n| self.visit(n));
        if receiver.is_none() && !self.function {
            self.declaration(node, name);
        }
        self.arguments(node);
        if name == "new" {
            if let Some(row) = self.made(node, object, block) {
                return row;
            }
        }
        let mut row = match object {
            None => self.bare(name),
            Some(0 | NIL) => 0,
            Some(object) => self.t.add(json!(["M", object, name])),
        };
        self.t.fill(site, row);
        if let Some(new) = new {
            self.t.fill(new, row);
        }
        if let Some(block) = block {
            if receiver.is_none() && self.defines(block)
                || matches!(
                    name,
                    "class_eval" | "instance_eval" | "class_exec" | "instance_exec" | "module_eval"
                )
            {
                self.enter(
                    json!({"p":self.scope, "k":"block"}),
                    block.child_by_field_name("body"),
                    None,
                );
            } else {
                let object = object.unwrap_or(0);
                let first = match name {
                    "each" | "map" | "select" | "reject" | "each_with_index" | "flat_map"
                    | "collect" | "find" | "detect" | "any?" | "all?" | "none?"
                    | "each_with_object" | "filter" | "filter_map" | "sort_by" | "group_by"
                    | "reverse_each" | "partition" | "sum" | "count" | "min_by" | "max_by"
                    | "delete_if" | "map!" | "each_entry" => self.wrap("E", object),
                    "tap" | "then" | "yield_self" => object,
                    _ => 0,
                };
                let result = self.block(block, &[first]);
                if matches!(name, "map" | "collect" | "filter_map") && object > NIL {
                    row = self.wrap("A", result);
                } else if matches!(name, "then" | "yield_self") {
                    row = result;
                }
            }
        }
        if matches!(name, "raise" | "exit" | "abort" | "throw") && receiver.is_none() {
            return NIL;
        }
        row
    }

    /// `Class.new(Base) do`, `Struct.new(:a) do` and `Module.new do`.
    fn made(
        &mut self,
        node: Node<'_>,
        object: Option<usize>,
        block: Option<Node<'_>>,
    ) -> Option<usize> {
        let class = &self.t.rows[object?];
        let kind = match class[2]
            .as_str()
            .filter(|_| class[0] == "C")?
            .trim_start_matches("::")
        {
            "Class" => "class",
            "Module" => "module",
            "Struct" => "struct",
            _ => return None,
        };
        let mut scope = json!({"p":self.scope, "k":kind});
        let list = node
            .child_by_field_name("arguments")
            .map(children)
            .unwrap_or_default();
        if kind == "class" {
            scope["sup"] = list.first().map_or(NIL, |n| self.visit(*n)).into();
        } else if kind == "struct" {
            for name in list.iter().filter(|n| n.kind() == "simple_symbol") {
                scope["m"][self.t.text(*name).trim_start_matches(':')] = json!({"t":0});
            }
        }
        let index = self.enter(
            scope,
            block.and_then(|n| n.child_by_field_name("body")),
            None,
        );
        Some(self.t.add(json!(["mod", index])))
    }

    /// Calls in a class body that declare something.
    fn declaration(&mut self, node: Node<'_>, name: &str) {
        let list = node
            .child_by_field_name("arguments")
            .map(children)
            .unwrap_or_default();
        let symbol = |facts: &Self, n: &Node<'_>| {
            facts
                .text(*n)
                .trim_start_matches(':')
                .trim_matches(['"', '\''])
                .to_owned()
        };
        match name {
            "include" | "prepend" | "extend" => {
                for value in list {
                    let row = self.visit(value);
                    let place = self.t.site(node, "type", last(self.t.text(value)));
                    self.t.fill(place, row);
                    let key = match (name, self.own) {
                        ("include", true) | ("extend", _) => "ext",
                        ("include", _) => "inc",
                        _ => "pre",
                    };
                    push(&mut self.scopes[self.scope], key, row.into());
                }
            }
            "attr_reader" | "attr_accessor" | "attr_writer" | "attr" => {
                for value in list
                    .iter()
                    .filter(|n| matches!(n.kind(), "simple_symbol" | "string"))
                {
                    let name = symbol(self, value);
                    let single = self.own;
                    if name.is_empty() {
                        continue;
                    }
                    if !self.text(node).starts_with("attr_writer") {
                        let row = self
                            .t
                            .add(json!(["I", self.scope, single, format!("@{name}")]));
                        self.declare(single, &name, json!({"t":row}));
                    }
                    if !self.text(node).starts_with("attr_reader") {
                        self.declare(single, &format!("{name}="), json!({"t":0}));
                    }
                }
            }
            "alias_method" => {
                if let [new, old] = &list[..] {
                    let pair = json!([symbol(self, new), symbol(self, old)]);
                    let key = if self.own { "sal" } else { "al" };
                    push(&mut self.scopes[self.scope], key, pair);
                }
            }
            "define_method"
            | "def_delegator"
            | "def_delegators"
            | "delegate"
            | "def_instance_delegators" => {
                let other = name != "define_method";
                for value in list.iter().filter(|n| n.kind() == "simple_symbol") {
                    let name = symbol(self, value);
                    let single = self.own;
                    self.declare(single, &name, json!({"t":0, "other":other}));
                }
            }
            "module_function" => {
                if list.is_empty() {
                    self.scopes[self.scope]["both"] = true.into();
                }
                for value in &list {
                    let name = symbol(self, value);
                    push(&mut self.scopes[self.scope], "fn", name.into());
                }
            }
            _ => {}
        }
    }

    /// `super`, with or without arguments.
    fn above(&mut self, node: Node<'_>, site: bool) -> usize {
        let place = site.then(|| self.t.site(node, "calls", "super"));
        self.arguments(node);
        let Some(method) = self.method.clone() else {
            return 0;
        };
        let row = self.t.add(json!(["^", self.scope, self.single, method]));
        match place {
            Some(place) => self.t.fill(place, row),
            None => {
                let place = self.t.position(node);
                self.uses
                    .push((self.owner, place, "calls", "super".into(), row));
            }
        }
        if let Some(block) = node.child_by_field_name("block") {
            self.block(block, &[]);
        }
        row
    }

    /// Visit an expression and return its row.
    fn visit(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "class" | "module" => {
                self.module(node);
                NIL
            }
            "singleton_class" => {
                let mine = node
                    .child_by_field_name("value")
                    .is_some_and(|n| n.kind() == "self")
                    && self.single;
                let body = node.child_by_field_name("body");
                if mine || !self.function && self.scope != 0 {
                    self.within(self.scope, body, true, true, None);
                } else {
                    self.enter(json!({"p":self.scope, "k":"block"}), body, None);
                }
                NIL
            }
            "method" | "singleton_method" => {
                self.definition(node);
                NIL
            }
            "constant" | "scope_resolution" => {
                let name = self.text(node);
                if name.contains(['(', ' ', '\n', '.']) {
                    children(node).into_iter().for_each(|n| {
                        self.visit(n);
                    });
                    return 0;
                }
                let row = self.t.add(json!(["C", self.scope, name]));
                let site = self.t.site(node, "type", last(name));
                self.t.fill(site, row);
                let place = self.t.position(node);
                self.uses
                    .push((self.owner, place, "references", last(name).to_owned(), row));
                self.constants(node);
                row
            }
            "self" => self.me(),
            "nil" => NIL,
            "identifier" => {
                let name = self.text(node);
                if let Some(&(row, _)) = self.env.get(name) {
                    return row;
                }
                let site = self.t.site(node, "calls", name);
                if name == "module_function" && !self.function {
                    self.scopes[self.scope]["both"] = true.into();
                }
                let row = self.bare(name);
                self.t.fill(site, row);
                row
            }
            "instance_variable" | "class_variable" => {
                let single = self.single && node.kind() == "instance_variable" && !self.inside;
                self.t
                    .add(json!(["I", self.scope, single, self.t.text(node)]))
            }
            "super" => self.above(node, false),
            "call" => self.call(node),
            "assignment" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return 0;
                };
                // The variable exists in its own value.
                if left.kind() == "identifier" && !self.env.contains_key(self.t.text(left)) {
                    self.env
                        .insert(self.t.text(left).to_owned(), (NIL, self.depth));
                }
                let row = self.visit(right);
                if left.kind() == "left_assignment_list" && right.kind() == "right_assignment_list"
                {
                    let (left, right) = (children(left), children(right));
                    let plain = left.len() == right.len()
                        && left.iter().all(|n| n.kind() != "rest_assignment")
                        && right.iter().all(|n| n.kind() != "splat_argument");
                    // The values are visited already, and give the same rows again.
                    let rows: Vec<_> = right
                        .iter()
                        .map(|n| match n.kind() {
                            "identifier" | "constant" | "instance_variable" if plain => {
                                self.visit(*n)
                            }
                            _ => 0,
                        })
                        .collect();
                    for (at, target) in left.into_iter().enumerate() {
                        self.assign(target, rows.get(at).copied().unwrap_or(0));
                    }
                    return 0;
                }
                if left.kind() == "constant" && self.t.rows[row][0] == "mod" {
                    let index = self.t.rows[row][1].as_u64().unwrap_or_default() as usize;
                    let (line, column) = self.t.position(left);
                    if self.scopes[index]["n"].is_null() {
                        self.scopes[index]["n"] = self.t.text(left).into();
                        self.scopes[index]["l"] = json!([line, column]);
                        return row;
                    }
                }
                self.assign(left, row);
                row
            }
            "operator_assignment" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return 0;
                };
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n));
                let old = if left.kind() == "identifier" {
                    self.env.get(self.t.text(left)).map_or(NIL, |v| v.0)
                } else {
                    self.visit(left)
                };
                let new = self.maybe(|facts| facts.visit(right));
                let row = match operator {
                    "||=" if left.kind() == "identifier" => self.union(vec![old, new]),
                    "||=" => new,
                    _ => 0,
                };
                self.assign(left, row);
                if left.kind() == "identifier" {
                    row
                } else {
                    old
                }
            }
            "if" | "unless" | "if_modifier" | "unless_modifier" | "elsif" | "conditional" => {
                let condition = node.child_by_field_name("condition");
                if let Some(condition) = condition {
                    self.visit(condition);
                }
                let known = condition
                    .filter(|_| !node.kind().starts_with("unless"))
                    .and_then(|n| self.checked(n));
                let first = node
                    .child_by_field_name("consequence")
                    .or_else(|| node.child_by_field_name("body"));
                let first = first.map_or(NIL, |n| self.knowing(known, |facts| facts.visit(n)));
                let second = node.child_by_field_name("alternative");
                let second = second.map_or(NIL, |n| self.maybe(|facts| facts.visit(n)));
                self.union(vec![first, second])
            }
            "while" | "until" | "while_modifier" | "until_modifier" | "for" => {
                self.repeated(node, |facts| {
                    if let Some(pattern) = node.child_by_field_name("pattern") {
                        facts.assign(pattern, 0);
                    }
                    for part in children(node) {
                        if Some(part) != node.child_by_field_name("pattern") {
                            facts.visit(part);
                        }
                    }
                });
                NIL
            }
            "case" => {
                let value = node.child_by_field_name("value");
                if let Some(value) = value {
                    self.visit(value);
                }
                let mut rows = Vec::new();
                for part in children(node).into_iter().filter(|n| Some(*n) != value) {
                    if part.kind() != "when" {
                        rows.push(self.maybe(|facts| facts.visit(part)));
                        continue;
                    }
                    let mut classes = Vec::new();
                    for pattern in children(part).into_iter().filter(|n| n.kind() == "pattern") {
                        let row = self.body(pattern);
                        let class = pattern
                            .named_child(0)
                            .is_some_and(|n| matches!(n.kind(), "constant" | "scope_resolution"));
                        classes.push(if class { self.wrap("N", row) } else { 0 });
                    }
                    let class = self.union(classes);
                    let known = value
                        .filter(|n| n.kind() == "identifier")
                        .map(|n| (self.text(n), class));
                    let body = part.child_by_field_name("body");
                    rows.push(body.map_or(NIL, |n| self.knowing(known, |facts| facts.visit(n))));
                }
                self.union(rows)
            }
            "rescue" => {
                let mut rows = Vec::new();
                for class in child(node, "exceptions").map(children).unwrap_or_default() {
                    let row = self.visit(class);
                    rows.push(self.wrap("N", row));
                }
                let name = node
                    .child_by_field_name("variable")
                    .and_then(|n| n.named_child(0));
                self.maybe(|facts| {
                    if let Some(name) = name {
                        let row = if rows.is_empty() {
                            0
                        } else {
                            facts.union(rows)
                        };
                        facts.assign(name, row);
                    }
                    node.child_by_field_name("body")
                        .map_or(NIL, |n| facts.visit(n))
                })
            }
            "ensure" => {
                self.body(node);
                NIL
            }
            "return" => {
                let list = child(node, "argument_list")
                    .map(children)
                    .unwrap_or_default();
                let rows: Vec<_> = list.into_iter().map(|n| self.visit(n)).collect();
                let row = match rows[..] {
                    [] => NIL,
                    [row] => row,
                    _ => 0,
                };
                self.returns.push(row);
                NIL
            }
            "break" | "next" | "redo" | "retry" => {
                let row = self.body(node);
                self.returns.push(if row == NIL { NIL } else { 0 });
                NIL
            }
            "body_statement" | "begin" => {
                let mut row = NIL;
                let mut rows = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "rescue" | "else" => rows.push(self.visit(part)),
                        "ensure" => {
                            self.visit(part);
                        }
                        _ => row = self.visit(part),
                    }
                }
                rows.push(row);
                self.union(rows)
            }
            "then" | "else" | "do" | "parenthesized_statements" | "block_body" | "program" => {
                self.body(node)
            }
            "binary" => {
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
                    "&&" | "and" => {
                        let known = self.checked(left);
                        self.knowing(known, |facts| facts.visit(right))
                    }
                    "||" | "or" => {
                        let second = self.maybe(|facts| facts.visit(right));
                        self.union(vec![first, second])
                    }
                    _ => {
                        self.visit(right);
                        self.operation(node, first, operator)
                    }
                }
            }
            "unary" => {
                let row = node
                    .child_by_field_name("operand")
                    .map_or(0, |n| self.visit(n));
                match node
                    .child_by_field_name("operator")
                    .map_or("", |n| self.text(n))
                {
                    "!" | "not" => self.operation(node, row, "!"),
                    "-" => self.operation(node, row, "-@"),
                    "+" => self.operation(node, row, "+@"),
                    "~" => self.operation(node, row, "~"),
                    _ => 0,
                }
            }
            "array" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.visit(n)).collect();
                let row = self.union(rows);
                self.wrap("A", row)
            }
            "element_reference" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.visit(n)).collect();
                match rows[..] {
                    [first, ..] => self.operation(node, first, "[]"),
                    [] => 0,
                }
            }
            "string" | "integer" | "float" | "simple_symbol" | "delimited_symbol" | "regex"
            | "hash" | "subshell" | "heredoc_beginning" => {
                for inner in children(node) {
                    self.visit(inner);
                }
                let class = match node.kind() {
                    "string" | "subshell" | "heredoc_beginning" => "String",
                    "integer" => "Integer",
                    "float" => "Float",
                    "regex" => "Regexp",
                    "hash" => "Hash",
                    _ => "Symbol",
                };
                self.t.add(json!(["K", class]))
            }
            "lambda" => {
                let body = node.child_by_field_name("body");
                let before = self.env.clone();
                self.repeated(node, |facts| {
                    facts.parameters(node.child_by_field_name("parameters"), &[]);
                    if let Some(body) = body.and_then(|n| n.child_by_field_name("body")) {
                        facts.body(body);
                    }
                });
                // Its parameters and own variables end with it.
                let mut after = std::mem::replace(&mut self.env, before);
                let hidden: HashSet<_> = node
                    .child_by_field_name("parameters")
                    .map(children)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|n| self.text(n.child_by_field_name("name").unwrap_or(n)))
                    .collect();
                for (name, value) in &mut self.env {
                    if let Some(new) = after.remove(name).filter(|_| !hidden.contains(&**name)) {
                        *value = new;
                    }
                }
                0
            }
            "alias" => {
                if let [new, old] = children(node)[..] {
                    let name = |n: Node<'_>| self.text(n).trim_start_matches(':').to_owned();
                    let pair = json!([name(new), name(old)]);
                    push(
                        &mut self.scopes[self.scope],
                        if self.own { "sal" } else { "al" },
                        pair,
                    );
                }
                NIL
            }
            "pair" | "hash_key_symbol" => {
                if let Some(value) = node.child_by_field_name("value") {
                    self.visit(value);
                }
                if let Some(key) = node
                    .child_by_field_name("key")
                    .filter(|n| n.kind() != "hash_key_symbol")
                {
                    self.visit(key);
                }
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
}
