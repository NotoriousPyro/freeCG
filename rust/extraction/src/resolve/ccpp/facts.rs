// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one C, C++ or Objective-C file for the resolver.
//!
//! `file["cc"]` holds tables whose rows refer to each other by index:
//! - `macros`: names that a directive of this file replaces, with the new name if
//!   the directive only renames.
//! - `openers`: macros that open namespaces, with the path of the innermost one.
//! - `scopes`: `p` parent, `k` kind, `n` name of a namespace, `by` macro that opens it, `d` definition of a
//!   class or function, `q` class that qualifies an out-of-line member, `gen`
//!   template parameters, `use` namespaces and `with` single names it imports.
//! - `defs`: `n` name, `k` kind, `s` scope, `o` own scope, `l` line and column of
//!   its graph node, `t` type, `ps` parameter types, `a` accepted argument counts,
//!   `sg` parameters as written, `g` least count of template arguments of a template, `st` static, `c` const method, `mu` mutable field,
//!   `ref` a result by reference, true for `&&`, `win` only for Windows,
//!   `ex` explicit constructor,//!   `if` inside of a conditional directive, `b` bases.
//! - `exprs`: types and expressions. The first element is the operation, see
//!   `Index::compute`.
//!
//! Sites get `cc`, the row of what they name. Declared types become sites here,
//! because the kernel does not report them for these languages.

use super::super::dynamic::table::{child, children, Table};
use super::super::nodes;
use super::prepare::Space;
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

type Place = (u64, u64);

struct Facts<'s> {
    t: Table<'s>,
    macros: Vec<Value>,
    openers: Vec<Value>,
    scopes: Vec<Value>,
    defs: Vec<Value>,
    scope: usize,
    /// Local variables, innermost last.
    env: Vec<(&'s str, usize)>,
    /// Position of the graph node that declared types belong to.
    owner: Option<Place>,
    /// Declared types: (owner, node position, name, row).
    typed: Vec<(Option<Place>, Place, &'s str, usize)>,
    signature: bool,
    /// Parameters of the template declaration around the next item.
    template: Vec<&'s str>,
    /// The same parameters for the next function, and whether they have a default.
    generic: Vec<(&'s str, bool)>,
    mentions: HashSet<(usize, &'s str)>,
    /// Namespaces by braces, and the scopes of those that the tree closes early.
    spaces: Vec<Space<'s>>,
    reopened: HashMap<usize, usize>,
    /// Depth of conditional directives.
    conditions: usize,
    /// Inside a branch that only a compiler for Windows sees.
    windows: bool,
    cpp: bool,
}

/// A declared name with its type.
struct Named<'t> {
    node: Node<'t>,
    row: usize,
    /// Set on functions.
    function: Option<Node<'t>>,
}

/// `raw` is the source before `prepare` hid its macros.
pub(crate) fn annotate(file: &mut Value, src: &str, raw: &str, language: &str) {
    let grammar = if language == "objc" {
        Some(crate::objc_language())
    } else {
        codegraph_kernel::grammar_for(language)
    };
    let mut parser = tree_sitter::Parser::new();
    let tree = grammar
        .filter(|grammar| parser.set_language(grammar).is_ok())
        .and_then(|_| parser.parse(src, None));
    let Some(tree) = tree else { return };
    let mut facts = Facts {
        t: Table::new(src),
        macros: Vec::new(),
        openers: Vec::new(),
        scopes: vec![json!({"k":"file"})],
        defs: Vec::new(),
        scope: 0,
        env: Vec::new(),
        owner: None,
        typed: Vec::new(),
        signature: false,
        template: Vec::new(),
        generic: Vec::new(),
        mentions: HashSet::new(),
        spaces: if language == "cpp" {
            super::prepare::namespaces(src, raw)
        } else {
            Vec::new()
        },
        reopened: HashMap::new(),
        conditions: 0,
        windows: false,
        cpp: language == "cpp",
    };
    facts.items(tree.root_node());
    facts.finish(file);
}

impl<'s> Facts<'s> {
    fn finish(mut self, file: &mut Value) {
        let mut ids: HashMap<Place, &Value> = HashMap::new();
        let mut root = Value::Null;
        for node in nodes(file).filter(|n| n["kind"] != "import") {
            if node["kind"] == "file" {
                root = node["id"].clone();
            } else if let (Some(line), Some(column)) =
                (node["startLine"].as_u64(), node["startColumn"].as_u64())
            {
                ids.entry((line, column)).or_insert(&node["id"]);
            }
        }
        if root.is_null() {
            return;
        }
        let mut seen = HashSet::new();
        let mut sites = Vec::new();
        for (owner, (line, column), name, row) in &self.typed {
            let from = owner
                .and_then(|place| ids.get(&place).copied())
                .unwrap_or(&root);
            if *row != 0 && seen.insert((from.as_str(), *name)) {
                sites.push(json!({"fromNodeId":from, "referenceName":name,
                    "referenceKind":"references", "line":line, "column":column, "cc":row}));
            }
        }
        // The kernel links a use to a variable of the same file. Another branch of a
        // directive can hold the one that a compiler sees.
        let groups = super::prepare::divided(self.t.src);
        let lines: Vec<&str> = if groups.is_empty() {
            Vec::new()
        } else {
            self.t.src.lines().collect()
        };
        let doubtful: HashSet<String> = nodes(file)
            .filter(|n| matches!(n["kind"].as_str(), Some("variable" | "constant")))
            .filter(|n| {
                let line = n["startLine"].as_u64().unwrap_or(1) as usize - 1;
                let name = n["name"].as_str().unwrap_or_default();
                super::prepare::rivalled(&lines, &groups, line, name)
            })
            .filter_map(|n| n["id"].as_str().map(str::to_owned))
            .collect();
        if !doubtful.is_empty() {
            if let Some(list) = file["edges"].as_array_mut() {
                list.retain(|edge| {
                    edge["metadata"]["valueRef"] != true
                        || !edge["target"]
                            .as_str()
                            .is_some_and(|id| doubtful.contains(id))
                });
            }
        }
        // The kernel reports the type of a pointer field as a base class.
        let fields: HashSet<Place> = self.typed.iter().map(|t| t.1).collect();
        if let Some(list) = file["unresolvedReferences"].as_array_mut() {
            list.retain(|site| {
                site["referenceKind"] != "extends"
                    || !site["line"]
                        .as_u64()
                        .zip(site["column"].as_u64())
                        .is_some_and(|place| fields.contains(&place))
            });
        }
        self.t.assign(file, "cc", |kind| match kind {
            "calls" => "calls",
            "instantiates" => "new",
            "function_ref" => "value",
            _ => "type",
        });
        if let Some(list) = file["unresolvedReferences"].as_array_mut() {
            list.extend(sites);
        }
        self.t.uses(file, "cc", |kind| {
            Some(match kind {
                "calls" => "calls",
                "new" => "instantiates",
                "value" => "function_ref",
                _ => "references",
            })
        });
        file["cc"] = json!({"macros":self.macros, "openers":self.openers, "scopes":self.scopes,
                            "defs":self.defs, "exprs":self.t.rows, "cpp":self.cpp});
    }

    fn text(&self, node: Node<'_>) -> &'s str {
        self.t.text(node)
    }

    fn open(&mut self, mut scope: Value) -> usize {
        scope["p"] = self.scope.into();
        let template = std::mem::take(&mut self.template);
        if scope["k"] == "class" {
            self.generic.clear();
        }
        if !template.is_empty() {
            scope["gen"] = json!(template);
        }
        self.scopes.push(scope);
        self.scopes.len() - 1
    }

    fn within<T>(&mut self, scope: usize, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.scope, scope);
        let result = run(self);
        self.scope = outer;
        result
    }

    fn append(&mut self, key: &str, value: Value) {
        match self.scopes[self.scope][key].as_array_mut() {
            Some(list) => list.push(value),
            None => self.scopes[self.scope][key] = json!([value]),
        }
    }

    fn define(&mut self, name: &str, kind: &str, at: Option<Node<'_>>, mut def: Value) -> usize {
        def["n"] = name.into();
        def["k"] = kind.into();
        def["s"] = self.scope.into();
        if self.conditions > 0 {
            def["if"] = true.into();
        }
        if self.windows {
            def["win"] = true.into();
        }
        if let Some(at) = at {
            let (line, column) = self.t.position(at);
            def["l"] = json!([line, column]);
        }
        self.defs.push(def);
        self.defs.len() - 1
    }

    // Names and types

    /// Path text without template arguments, and the arguments of its last part.
    fn path(&mut self, node: Node<'_>) -> (String, Vec<usize>) {
        match node.kind() {
            "qualified_identifier" | "nested_namespace_specifier" => {
                let scope = node.child_by_field_name("scope");
                let name = node.child_by_field_name("name");
                if node.kind() == "nested_namespace_specifier" {
                    return (self.text(node).split_whitespace().collect(), vec![]);
                }
                let scope = scope.map_or(String::new(), |n| self.path(n).0);
                let (name, arguments) = name.map_or_else(Default::default, |n| self.path(n));
                (format!("{scope}::{name}"), arguments)
            }
            "template_type" | "template_function" | "template_method" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let arguments = node
                    .child_by_field_name("arguments")
                    .map(children)
                    .into_iter()
                    .flatten()
                    .map(|n| match n.kind() {
                        "type_descriptor" => self.descriptor(n),
                        _ => {
                            self.visit(n);
                            0
                        }
                    })
                    .collect();
                (name.to_owned(), arguments)
            }
            "dependent_name" | "dependent_type" => node
                .named_child(0)
                .map_or_else(Default::default, |n| self.path(n)),
            "operator_name" => (self.text(node).split_whitespace().collect(), vec![]),
            "operator_cast" => (String::from("operator"), vec![]),
            _ => (self.text(node).trim().to_owned(), vec![]),
        }
    }

    /// The identifier that ends a path.
    fn last<'t>(node: Node<'t>) -> Node<'t> {
        let mut node = node;
        while let Some(inner) = match node.kind() {
            "qualified_identifier" | "template_type" | "template_function" | "template_method" => {
                node.child_by_field_name("name")
            }
            "dependent_name" | "dependent_type" => node.named_child(0),
            _ => None,
        } {
            node = inner;
        }
        node
    }

    fn named(&mut self, node: Node<'_>, tag: bool) -> usize {
        let site = {
            let name = self.text(Self::last(node));
            self.t.site(node, "type", name)
        };
        let (path, arguments) = self.path(node);
        let member = path.rsplit("::").next().is_some_and(|name| {
            matches!(
                name,
                "iterator" | "const_iterator" | "reverse_iterator" | "const_reverse_iterator"
            )
        });
        let row = if tag {
            json!(["T", self.scope, path, arguments, 1])
        } else if let Some(outer) = member.then_some(node).and_then(|n| self.container(n)) {
            json!(["T", self.scope, path, arguments, 0, outer])
        } else {
            json!(["T", self.scope, path, arguments])
        };
        let row = self.t.add(row);
        self.t.fill(site, row);
        self.owners(node);
        let name = Self::last(node);
        self.t.mark(name, "references", self.t.text(name), row);
        if self.signature {
            let name = Self::last(node);
            let place = self.t.position(name);
            self.typed.push((self.owner, place, self.text(name), row));
        }
        row
    }

    /// Mark the classes in front of `::`.
    fn owners(&mut self, mut node: Node<'_>) {
        let mut path: Option<String> = None;
        while node.kind() == "qualified_identifier" {
            let own = node.child_by_field_name("scope");
            let name = own.map_or("", |n| self.text(Self::last(n)));
            path = Some(match path {
                Some(path) => format!("{path}::{name}"),
                None => name.to_owned(),
            });
            if let Some(own) = own {
                let row = self.t.add(json!(["T", self.scope, path, []]));
                self.t.mark(Self::last(own), "references", name, row);
            }
            let Some(next) = node.child_by_field_name("name") else {
                return;
            };
            node = next;
        }
    }

    /// Mark a name that the grammar does not read as a type.
    fn class_name(&mut self, node: Node<'_>) {
        let (path, _) = self.path(node);
        let row = self.t.add(json!(["T", self.scope, path, []]));
        let name = Self::last(node);
        self.t.mark(name, "references", self.t.text(name), row);
    }

    /// Row of `std::map<K, V>` in `std::map<K, V>::iterator`.
    fn container(&mut self, node: Node<'_>) -> Option<usize> {
        let mut outer: Vec<Node<'_>> = Vec::new();
        let mut node = node;
        while node.kind() == "qualified_identifier" {
            outer.extend(node.child_by_field_name("scope"));
            node = node.child_by_field_name("name")?;
        }
        let mut path = Vec::new();
        let mut arguments = Vec::new();
        for part in outer {
            let (name, own) = self.path(part);
            path.push(name);
            arguments = own;
        }
        (!path.is_empty()).then(|| {
            self.t
                .add(json!(["T", self.scope, path.join("::"), arguments]))
        })
    }

    /// Row of a type specifier. `auto` has none.
    fn ty(&mut self, node: Node<'_>) -> Option<usize> {
        Some(match node.kind() {
            "type_identifier"
            | "qualified_identifier"
            | "template_type"
            | "namespace_identifier" => self.named(node, false),
            "typedefed_identifier" | "typedefed_specifier" => 0,
            "primitive_type" | "sized_type_specifier" => {
                self.t.add(json!(["X", self.t.text(node)]))
            }
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                if node.child_by_field_name("body").is_some() {
                    let def = self.tagged(node, node);
                    return Some(self.t.add(json!(["D", def])));
                }
                match node.child_by_field_name("name") {
                    Some(name) => {
                        self.mention(name);
                        self.named(name, true)
                    }
                    None => 0,
                }
            }
            "placeholder_type_specifier" => return None,
            "decltype" => node.named_child(0).map_or(0, |n| self.visit(n)),
            "dependent_type" => return node.named_child(0).and_then(|n| self.ty(n)),
            "type_descriptor" => self.descriptor(node),
            _ => 0,
        })
    }

    /// `struct name` declares the name around functions and classes.
    fn mention(&mut self, node: Node<'_>) {
        let name = self.text(node);
        let mut scope = self.scope;
        while !matches!(self.scopes[scope]["k"].as_str(), Some("file" | "ns")) {
            scope = self.scopes[scope]["p"].as_u64().unwrap_or_default() as usize;
        }
        if node.kind() == "type_identifier" && self.mentions.insert((scope, name)) {
            self.within(scope, |facts| facts.define(name, "fwd", None, json!({})));
        }
    }

    /// Run in the branch of a directive, or in its alternative.
    fn branch(&mut self, node: Node<'_>, run: impl FnOnce(&mut Self)) {
        let outer = self.windows;
        self.windows = match node.parent().map(|own| (own, self.platform(own))) {
            Some((own, Some(windows))) => {
                let other = own.child_by_field_name("alternative") == Some(node);
                outer || windows != other
            }
            _ => outer,
        };
        run(self);
        self.windows = outer;
    }

    /// Whether a directive asks for Windows, or for any other system.
    fn platform(&self, node: Node<'_>) -> Option<bool> {
        let macros = |text: &str| {
            matches!(
                text,
                "_WIN32" | "WIN32" | "_WIN64" | "__WIN32__" | "_MSC_VER" | "__BORLANDC__"
            )
        };
        if let Some(name) = node
            .child_by_field_name("name")
            .filter(|_| node.kind() == "preproc_ifdef")
        {
            let positive = node.child(0).is_some_and(|n| n.kind() == "#ifdef");
            return macros(self.text(name)).then_some(positive);
        }
        let text = self.text(node.child_by_field_name("condition")?);
        let (positive, text) = match text.trim().strip_prefix('!') {
            Some(rest) => (false, rest),
            None => (true, text.trim()),
        };
        let name = text
            .strip_prefix("defined")
            .unwrap_or(text)
            .trim_matches(|c: char| c == '(' || c == ')' || c.is_whitespace());
        macros(name).then_some(positive)
    }

    fn wrap(&mut self, operation: &str, row: usize) -> usize {
        if row == 0 && operation != "F" {
            return 0;
        }
        self.t.add(json!([operation, row]))
    }

    /// Type of a declaration without its declarators. None for `auto`.
    fn specifier(&mut self, node: Node<'_>) -> Option<usize> {
        let row = match node.child_by_field_name("type") {
            Some(ty) => self.ty(ty)?,
            None => 0,
        };
        let constant = children(node).iter().any(|n| {
            n.kind() == "type_qualifier" && matches!(self.text(*n), "const" | "constexpr")
        });
        Some(if constant { self.wrap("C", row) } else { row })
    }

    fn descriptor(&mut self, node: Node<'_>) -> usize {
        let row = self.specifier(node).unwrap_or(0);
        match node.child_by_field_name("declarator") {
            Some(declarator) => self.declared(declarator, row).row,
            None => row,
        }
    }

    /// Follow a declarator to its name.
    fn declared<'t>(&mut self, mut node: Node<'t>, mut row: usize) -> Named<'t> {
        let mut function = None;
        loop {
            let next = node.child_by_field_name("declarator").or_else(|| {
                children(node)
                    .into_iter()
                    .find(|n| n.kind() != "type_qualifier")
            });
            match node.kind() {
                "pointer_declarator"
                | "abstract_pointer_declarator"
                | "array_declarator"
                | "abstract_array_declarator"
                | "pointer_type_declarator"
                | "block_pointer_declarator"
                | "abstract_block_pointer_declarator" => row = self.wrap("P", row),
                "function_declarator" | "abstract_function_declarator" => {
                    let mut inner = next;
                    while let Some(n) = inner.filter(|n| {
                        matches!(
                            n.kind(),
                            "parenthesized_declarator" | "abstract_parenthesized_declarator"
                        )
                    }) {
                        inner = n.named_child(0);
                    }
                    let pointer = node.kind() != "function_declarator"
                        || inner.is_none_or(|n| {
                            matches!(
                                n.kind(),
                                "pointer_declarator"
                                    | "abstract_pointer_declarator"
                                    | "block_pointer_declarator"
                                    | "reference_declarator"
                            )
                        });
                    if pointer || function.is_some() {
                        self.parameters(node);
                        row = self.wrap("F", row);
                        function = None;
                    } else {
                        function = Some(node);
                    }
                }
                "init_declarator"
                | "reference_declarator"
                | "abstract_reference_declarator"
                | "parenthesized_declarator"
                | "abstract_parenthesized_declarator"
                | "attributed_declarator"
                | "variadic_declarator" => {}
                _ => {
                    return Named {
                        node,
                        row,
                        function,
                    }
                }
            }
            match next {
                Some(next) if next.kind() != "parameter_list" => node = next,
                _ => {
                    return Named {
                        node,
                        row,
                        function,
                    }
                }
            }
        }
    }

    /// Types and names of parameters, and the accepted argument counts.
    fn parameters<'t>(
        &mut self,
        declarator: Node<'t>,
    ) -> Vec<(Option<Node<'t>>, usize, String, bool)> {
        let Some(list) = declarator.child_by_field_name("parameters") else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for node in children(list) {
            match node.kind() {
                "parameter_declaration"
                | "optional_parameter_declaration"
                | "variadic_parameter_declaration" => {
                    let mut row = self.specifier(node).unwrap_or(0);
                    let mut shape = node
                        .child_by_field_name("type")
                        .map_or("", |n| self.text(n))
                        .to_owned();
                    let mut name = None;
                    let mut pack = node.kind() == "variadic_parameter_declaration";
                    if let Some(declarator) = node.child_by_field_name("declarator") {
                        let named = self.declared(declarator, row);
                        row = named.row;
                        if matches!(
                            named.node.kind(),
                            "identifier" | "type_identifier" | "field_identifier"
                        ) {
                            name = Some(named.node);
                        }
                        if named.function.is_some() {
                            row = self.wrap("F", row);
                        }
                        let text = self.text(declarator);
                        let own = name.map_or("", |n| self.text(n));
                        shape.push_str(&text.replacen(own, "", usize::from(!own.is_empty())));
                        pack |= text.contains("...");
                    }
                    if row != 0 && self.t.rows[row][0] == "X" && self.t.rows[row][1] == "void" {
                        continue;
                    }
                    if children(node)
                        .iter()
                        .any(|n| n.kind() == "type_qualifier" && self.text(*n) == "const")
                    {
                        shape.insert_str(0, "const ");
                    }
                    if pack {
                        found.push((name, row, "...".into(), true));
                    } else {
                        let optional = node.kind() == "optional_parameter_declaration";
                        if let Some(value) = node.child_by_field_name("default_value") {
                            let signature = std::mem::take(&mut self.signature);
                            self.visit(value);
                            self.signature = signature;
                        }
                        found.push((name, row, plain(&shape), optional));
                    }
                }
                // Old style definitions name their parameters only.
                "identifier" => found.push((Some(node), 0, String::new(), false)),
                "variadic_parameter" => found.push((None, 0, "...".into(), true)),
                _ => {}
            }
        }
        let mut cursor = list.walk();
        if list.children(&mut cursor).any(|n| n.kind() == "...")
            && found.last().is_none_or(|p| p.2 != "...")
        {
            found.push((None, 0, "...".into(), true));
        }
        found
    }

    // Declarations

    fn items(&mut self, node: Node<'_>) {
        for item in children(node) {
            self.placed(item);
        }
    }

    fn placed(&mut self, item: Node<'_>) {
        match self.reopen(item) {
            Some(scope) => self.within(scope, |facts| facts.item(item)),
            None => self.item(item),
        }
    }

    /// The namespace around an item that an earlier syntax error moved out of it, or
    /// that a macro opens.
    fn reopen(&mut self, item: Node<'_>) -> Option<usize> {
        if self.spaces.is_empty() {
            return None;
        }
        let mut depth = 0;
        let mut scope = self.scope;
        while scope != 0 {
            if self.scopes[scope]["k"] != "ns" {
                return None;
            }
            depth += 1;
            scope = self.scopes[scope]["p"].as_u64().unwrap_or_default() as usize;
        }
        let at = item.start_byte();
        let around: Vec<_> = (0..self.spaces.len())
            .filter(|&n| self.spaces[n].from <= at && at < self.spaces[n].to)
            .collect();
        let mut scope = self.scope;
        for &n in around.get(depth..).filter(|rest| !rest.is_empty())? {
            scope = match self.reopened.get(&n) {
                Some(&known) => known,
                None => {
                    let name: String = self.spaces[n].name.split_whitespace().collect();
                    let inline = self.spaces[n].inline;
                    let own = self.within(scope, |facts| {
                        facts.open(if facts.spaces[n].by_macro {
                            json!({"k":"ns", "by":name})
                        } else {
                            json!({"k":"ns", "n":name, "inline":inline})
                        })
                    });
                    self.reopened.insert(n, own);
                    own
                }
            };
        }
        Some(scope)
    }

    fn item(&mut self, node: Node<'_>) {
        match node.kind() {
            "namespace_definition" => {
                let Some(body) = node.child_by_field_name("body") else {
                    return;
                };
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let name: String = name.split_whitespace().collect();
                let inline = node.child(0).is_some_and(|n| n.kind() == "inline");
                let scope = self.open(json!({"k":"ns", "n":name}));
                if inline {
                    self.scopes[scope]["inline"] = true.into();
                }
                self.within(scope, |facts| facts.items(body));
            }
            "linkage_specification" => {
                if let Some(body) = node.child_by_field_name("body") {
                    match body.kind() {
                        "declaration_list" => self.items(body),
                        _ => self.item(body),
                    }
                }
            }
            "preproc_def" | "preproc_function_def" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let value = node
                    .child_by_field_name("value")
                    .map_or("", |n| self.text(n));
                if value.trim() != name
                    && (node.kind() == "preproc_function_def" || !value.trim().is_empty())
                {
                    let value = value.trim();
                    if let Some(path) = super::prepare::opened(value) {
                        self.openers.push(json!([name, path]));
                    }
                    let rename = node.kind() == "preproc_def"
                        && value.chars().all(|c| c == '_' || c.is_alphanumeric());
                    self.macros.push(json!([name, rename.then_some(value)]));
                }
            }
            "preproc_if" => {
                let off = node
                    .child_by_field_name("condition")
                    .is_some_and(|n| self.text(n) == "0");
                let other = node.child_by_field_name("alternative");
                self.conditions += 1;
                for inner in children(node) {
                    if !off || other == Some(inner) {
                        self.branch(inner, |facts| facts.placed(inner));
                    }
                }
                self.conditions -= 1;
            }
            "preproc_elif" => {
                for inner in children(node) {
                    self.branch(inner, |facts| facts.placed(inner));
                }
            }
            "preproc_ifdef" => {
                // The guard of a header has the whole file inside.
                let guard = node
                    .parent()
                    .is_some_and(|n| n.kind() == "translation_unit")
                    && node.child_by_field_name("alternative").is_none()
                    && node.child(0).is_some_and(|n| n.kind() == "#ifndef")
                    && node.next_named_sibling().is_none();
                self.conditions += usize::from(!guard);
                if self.platform(node).is_some() {
                    for inner in children(node) {
                        self.branch(inner, |facts| facts.placed(inner));
                    }
                } else {
                    self.items(node);
                }
                self.conditions -= usize::from(!guard);
            }
            "template_declaration" => {
                self.template = node
                    .child_by_field_name("parameters")
                    .map(children)
                    .into_iter()
                    .flatten()
                    .map(|n| {
                        let name = n
                            .child_by_field_name("name")
                            .or_else(|| child(n, "type_identifier"));
                        let name = name.or_else(|| child(n, "identifier"));
                        let value = n
                            .child_by_field_name("declarator")
                            .filter(|n| n.kind() == "identifier");
                        value.or(name).map_or("", |n| self.text(n))
                    })
                    .collect();
                self.generic = node
                    .child_by_field_name("parameters")
                    .map(children)
                    .into_iter()
                    .flatten()
                    .zip(&self.template)
                    .map(|(n, name)| {
                        let free =
                            n.kind().starts_with("optional") || n.kind().contains("variadic");
                        (*name, free)
                    })
                    .collect();
                if self.template.is_empty() {
                    // A full specialization.
                    self.template.push("");
                }
                for inner in children(node) {
                    if inner.kind() != "template_parameter_list" {
                        self.item(inner);
                    }
                }
                self.template.clear();
                self.generic.clear();
            }
            "function_definition" => self.function(node),
            "declaration" | "field_declaration" => self.declaration(node),
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                if node.child_by_field_name("body").is_some() {
                    self.tagged(node, node);
                } else if let Some(name) = node.child_by_field_name("name") {
                    let name = self.path(name).0;
                    self.define(&name, "fwd", None, json!({}));
                }
            }
            "type_definition" => self.typedef(node),
            "alias_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let scope = self.open(json!({"k":"block"}));
                let row = self.signed(Some(node), |facts| {
                    facts.within(scope, |facts| {
                        node.child_by_field_name("type")
                            .map_or(0, |n| facts.descriptor(n))
                    })
                });
                self.define(name, "alias", Some(node), json!({"t":row}));
            }
            "using_declaration" => {
                let Some(name) = children(node).into_iter().last() else {
                    return;
                };
                let path = self.path(name).0;
                let mut cursor = node.walk();
                let whole = node.children(&mut cursor).any(|n| n.kind() == "namespace");
                self.append(if whole { "use" } else { "with" }, path.into());
            }
            "namespace_alias_definition" => {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                if let Some(target) = children(node).into_iter().last() {
                    let path = self.path(target).0;
                    self.append("short", json!([name, path]));
                }
            }
            "friend_declaration"
                if node.named_child(0).is_some_and(|n| {
                    !matches!(n.kind(), "declaration" | "function_definition")
                }) =>
            {
                let named = node.named_child(0);
                let name = named.map(|n| n.child_by_field_name("name").unwrap_or(n));
                if let Some(name) = name.filter(|n| n.kind() == "type_identifier") {
                    let row = self
                        .t
                        .add(json!(["T", self.scope, self.t.text(name), [], 1]));
                    self.t.mark(name, "references", self.t.text(name), row);
                }
            }
            "friend_declaration" => {
                // A friend function is one of the namespace around the class.
                let mut space = self.scope;
                while self.scopes[space]["k"] == "class" {
                    space = self.scopes[space]["p"].as_u64().unwrap_or_default() as usize;
                }
                let (first, own) = (self.defs.len(), self.scope);
                let named = node.named_child(0);
                match named.filter(|n| n.kind() == "function_definition") {
                    Some(body) => self.function(body),
                    None => named.into_iter().for_each(|n| self.declaration(n)),
                }
                for def in &mut self.defs[first..] {
                    if def["s"] == own && matches!(def["k"].as_str(), Some("fn" | "proto")) {
                        def["s"] = space.into();
                    }
                }
            }
            "access_specifier" | "preproc_include" | "preproc_call" => {}
            "expression_statement" => {
                self.visit(node);
            }
            _ if node.is_named() && node.child_count() > 0 => self.items(node),
            _ => {}
        }
    }

    /// Record the types that `run` reads as references from the node at `owner`.
    fn signed<T>(&mut self, owner: Option<Node<'_>>, run: impl FnOnce(&mut Self) -> T) -> T {
        let place = owner.map(|n| self.t.position(n)).or(self.owner);
        let outer = std::mem::replace(&mut self.owner, place);
        let signature = std::mem::replace(&mut self.signature, true);
        let result = run(self);
        self.owner = outer;
        self.signature = signature;
        result
    }

    /// Class, struct, union or enum with a body. `at` is its graph node.
    fn tagged(&mut self, node: Node<'_>, at: Node<'_>) -> usize {
        let name = node.child_by_field_name("name");
        let special = name.is_some_and(|n| n.kind() == "template_type");
        let (path, arguments) = if special && !self.template.is_empty() {
            // The parameters stand in the name of a specialization too.
            let template = self.template.clone();
            let own = self.open(json!({"k":"block"}));
            self.template = template;
            self.within(own, |facts| {
                name.map_or_else(Default::default, |n| facts.path(n))
            })
        } else {
            name.map_or_else(Default::default, |n| self.path(n))
        };
        let kind = if node.kind() == "enum_specifier" {
            "enum"
        } else {
            "class"
        };
        // Unions have no graph node.
        let place = (node.kind() != "union_specifier" || at != node).then_some(at);
        let def = self.define(&path, kind, place, json!({}));
        if !arguments.is_empty() || special {
            self.defs[def]["special"] = true.into();
        }
        if kind == "enum" {
            let row = self.t.add(json!(["D", def]));
            let items = node
                .child_by_field_name("body")
                .map(children)
                .into_iter()
                .flatten();
            for item in items.filter(|n| n.kind() == "enumerator") {
                let name = item
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                self.define(name, "item", None, json!({"t":row}));
            }
            return def;
        }
        let scope = self.open(json!({"k":"class", "d":def}));
        self.defs[def]["o"] = scope.into();
        let signature = std::mem::take(&mut self.signature);
        let bases: Vec<_> = self.within(scope, |facts| {
            child(node, "base_class_clause")
                .map(children)
                .into_iter()
                .flatten()
                .filter(|n| {
                    matches!(
                        n.kind(),
                        "type_identifier" | "qualified_identifier" | "template_type"
                    )
                })
                .map(|n| facts.named(n, false))
                .collect()
        });
        if !bases.is_empty() {
            self.defs[def]["b"] = json!(bases);
        }
        if let Some(body) = node.child_by_field_name("body") {
            let outer = self.owner;
            if let Some(place) = place {
                self.owner = Some(self.t.position(place));
            }
            let env = std::mem::take(&mut self.env);
            self.within(scope, |facts| facts.items(body));
            self.env = env;
            self.owner = outer;
        }
        self.signature = signature;
        def
    }

    fn typedef(&mut self, node: Node<'_>) {
        let Some(ty) = node.child_by_field_name("type") else {
            return;
        };
        let body = ty.child_by_field_name("body").is_some();
        // The kernel names the whole definition after its first declarator.
        let row = if body {
            let def = self.tagged(ty, node);
            self.t.add(json!(["D", def]))
        } else {
            self.signed(Some(node), |facts| facts.specifier(node))
                .unwrap_or(0)
        };
        let mut cursor = node.walk();
        let names: Vec<_> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        for (n, declarator) in names.into_iter().enumerate() {
            let named = self.signed(Some(node), |facts| {
                let named = facts.declared(declarator, row);
                if let Some(function) = named.function {
                    facts.parameters(function);
                }
                named
            });
            let row = match named.function {
                Some(_) => self.wrap("F", named.row),
                None => named.row,
            };
            let name = self.text(named.node);
            self.define(name, "alias", (n == 0).then_some(node), json!({"t":row}));
        }
    }

    /// Shared facts of prototypes and definitions.
    fn callable(
        &mut self,
        declarator: Node<'_>,
        node: Node<'_>,
        row: usize,
    ) -> (Value, Vec<(&'s str, usize)>) {
        let mut locals = Vec::new();
        let generic = std::mem::take(&mut self.generic);
        let (mut types, mut shapes) = (Vec::new(), Vec::new());
        let (mut least, mut most) = (0, Some(0));
        for (name, row, shape, optional) in self.parameters(declarator) {
            if let Some(name) = name {
                locals.push((self.text(name), row));
            }
            if shape == "..." {
                most = None;
                continue;
            }
            types.push(row);
            shapes.push(shape);
            least += usize::from(!optional);
            most = most.map(|n| n + 1);
        }
        let empty = declarator
            .child_by_field_name("parameters")
            .is_none_or(|n| n.named_child_count() == 0);
        if empty && !self.cpp && node.kind() != "function_definition" {
            most = None;
        }
        // Template arguments that no parameter can give.
        let needed = generic
            .iter()
            .rposition(|(name, free)| {
                let word = |c: char| c != '_' && !c.is_alphanumeric();
                !free && !shapes.iter().any(|s| s.split(word).any(|w| w == *name))
            })
            .map_or(0, |at| at + 1);
        let mut def = json!({"a":[least, most], "ps":types, "sg":shapes, "t":row});
        if !generic.is_empty() {
            def["g"] = needed.into();
        }
        let mut cursor = declarator.walk();
        if declarator
            .children(&mut cursor)
            .any(|n| n.kind() == "type_qualifier" && self.text(n) == "const")
        {
            def["c"] = true.into();
        }
        let stored = |facts: &Self, node: Node<'_>| {
            children(node).iter().any(|n| {
                n.kind() == "storage_class_specifier"
                    && facts.text(*n).split_whitespace().any(|w| w == "static")
            })
        };
        if stored(self, node) {
            def["st"] = true.into();
        }
        // The result can be an lvalue.
        let mut outer = declarator.parent();
        while let Some(own) = outer.filter(|n| n.kind().ends_with("_declarator")) {
            if own.kind() == "reference_declarator" {
                def["ref"] = self.text(own).starts_with("&&").into();
            }
            outer = own.parent();
        }
        if child(node, "explicit_function_specifier").is_some() {
            def["ex"] = true.into();
        }
        if let Some(result) =
            child(declarator, "trailing_return_type").and_then(|n| n.named_child(0))
        {
            def["t"] = self.descriptor(result).into();
        }
        (def, locals)
    }

    /// Name and qualifier of `Class::name`.
    fn split(&mut self, node: Node<'_>) -> (String, Option<String>) {
        let path = self.path(node).0;
        // A macro in front of the type glues the type to the name.
        let path = if path.starts_with("operator") || path.contains("::operator") {
            path
        } else {
            path.split_whitespace()
                .last()
                .unwrap_or_default()
                .to_owned()
        };
        match path.rfind("::") {
            Some(at) => (path[at + 2..].to_owned(), Some(path[..at].to_owned())),
            None => (path, None),
        }
    }

    fn function(&mut self, node: Node<'_>) {
        let template = self.template.clone();
        // The type in front of `Class::name` is outside of the class.
        let outside = node.child_by_field_name("declarator").is_some_and(|mut n| {
            while let Some(inner) = n.child_by_field_name("declarator").or_else(|| {
                (n.kind() == "reference_declarator")
                    .then(|| n.named_child(0))
                    .flatten()
            }) {
                n = inner;
            }
            n.kind() == "qualified_identifier"
        });
        let before = outside.then(|| self.open(json!({"k":"block"})));
        self.template = template;
        let scope = self.open(json!({"k":"fn"}));
        let env = std::mem::take(&mut self.env);
        let Some(declarator) = node.child_by_field_name("declarator") else {
            if let Some(body) = node.child_by_field_name("body") {
                self.within(scope, |facts| facts.visit(body));
            }
            self.env = env;
            return;
        };
        // Sites in the types of the definition look from inside its class.
        let (named, def, locals, path) = self.within(scope, |facts| {
            facts.signed(Some(node), |facts| {
                let row = facts
                    .within(before.unwrap_or(scope), |facts| facts.specifier(node))
                    .unwrap_or(0);
                let named = facts.declared(declarator, row);
                let path = facts.split(named.node);
                let (def, locals) = match named.function {
                    Some(function) => facts.callable(function, node, named.row),
                    None => (json!({"t":named.row, "a":[0, 0]}), vec![]),
                };
                (named, def, locals, path)
            })
        });
        self.owners(named.node);
        let (name, mut qualifier) = path;
        if let Some(place) = fixture(&name) {
            // The body is a method of a class that extends the fixture.
            let list = named
                .function
                .and_then(|n| n.child_by_field_name("parameters"));
            qualifier = list
                .and_then(|n| n.named_child(place))
                .map(|n| self.text(n).trim().to_owned());
        }
        if let Some(qualifier) = qualifier {
            self.scopes[scope]["q"] = qualifier.into();
        }
        let known = named.function.is_some() || Self::last(named.node).kind() == "operator_cast";
        if known && !name.is_empty() {
            let def = self.define(&name, "fn", Some(node), def);
            self.defs[def]["o"] = scope.into();
            self.scopes[scope]["d"] = def.into();
        }
        self.env = locals;
        self.within(scope, |facts| {
            if let Some(list) = child(node, "field_initializer_list") {
                facts.visit(list);
            }
            if let Some(body) = node.child_by_field_name("body") {
                facts.visit(body);
            }
            // Bodies that the grammar attaches after an unknown macro.
            for inner in children(node) {
                if inner.kind() == "ERROR" {
                    facts.visit(inner);
                }
            }
        });
        self.env = env;
    }

    /// A declaration outside function bodies.
    fn declaration(&mut self, node: Node<'_>) {
        let field = node.kind() == "field_declaration";
        let class = self.scopes[self.scope]["k"] == "class";
        // Prototypes of templates own their parameters.
        let scope = if self.template.is_empty() {
            self.scope
        } else {
            self.open(json!({"k":"block"}))
        };
        let mut cursor = node.walk();
        let list: Vec<_> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        if let Some(name) = node
            .child_by_field_name("type")
            .filter(|n| list.is_empty() && n.child_by_field_name("body").is_none())
            .and_then(|n| {
                n.child_by_field_name("name")
                    .filter(|_| n.kind().ends_with("_specifier"))
            })
        {
            // `struct Inner;`
            let name = self.path(name).0;
            self.define(&name, "fwd", None, json!({}));
            return;
        }
        let prototype = |n: &Node<'_>| {
            let mut n = *n;
            while let Some(inner) = n.child_by_field_name("declarator") {
                if n.kind() == "function_declarator" {
                    return true;
                }
                n = inner;
            }
            n.kind() == "reference_declarator"
        };
        // File scope prototypes have no node that could own their types.
        let silent = !class && !field && list.iter().all(prototype);
        let row = self.within(scope, |facts| {
            if silent {
                return facts.specifier(node).unwrap_or(0);
            }
            let owner = (!class).then(|| list.first().copied()).flatten();
            facts.signed(owner, |facts| facts.specifier(node).unwrap_or(0))
        });
        let fixed = children(node)
            .iter()
            .any(|n| n.kind() == "storage_class_specifier" && self.text(*n) == "static");
        for declarator in list {
            let named = self.within(scope, |facts| facts.declared(declarator, row));
            if let Some(function) = named.function {
                let (name, qualifier) = self.split(named.node);
                let (def, _) = self.within(scope, |facts| {
                    if class {
                        facts.signed(None, |facts| facts.callable(function, node, named.row))
                    } else {
                        facts.callable(function, node, named.row)
                    }
                });
                if qualifier.is_none() {
                    let def = self.define(&name, "proto", None, def);
                    if scope != self.scope {
                        self.defs[def]["o"] = scope.into();
                    }
                }
                continue;
            }
            let name = self.text(named.node);
            if !matches!(
                named.node.kind(),
                "identifier" | "field_identifier" | "type_identifier"
            ) {
                // Static members, `int Class::count = 0`.
                self.owners(named.node);
                if let Some(value) = declarator.child_by_field_name("value") {
                    self.visit(value);
                }
                continue;
            }
            let mut def = json!({"t":named.row});
            if fixed {
                def["st"] = true.into();
            }
            if children(node).iter().any(|n| self.text(*n) == "mutable") {
                def["mu"] = true.into();
            }
            self.define(
                name,
                if class { "field" } else { "var" },
                Some(declarator),
                def,
            );
            if let Some(value) = declarator.child_by_field_name("value") {
                self.visit(value);
            }
        }
        if let Some(value) = node.child_by_field_name("default_value") {
            self.visit(value);
        }
    }

    // Statements and expressions

    fn local(&self, name: &str) -> Option<usize> {
        self.env
            .iter()
            .rev()
            .find(|(own, _)| *own == name)
            .map(|(_, row)| *row)
    }

    fn block(&mut self, node: Node<'_>) {
        let depth = self.env.len();
        for inner in children(node) {
            self.visit(inner);
        }
        self.env.truncate(depth);
    }

    /// Declaration inside a function.
    fn variables(&mut self, node: Node<'_>) {
        let ty = node.child_by_field_name("type");
        let mut cursor = node.walk();
        let list: Vec<_> = node
            .children_by_field_name("declarator", &mut cursor)
            .collect();
        let builds = self.cpp
            && ty.is_some_and(|n| {
                matches!(
                    n.kind(),
                    "type_identifier" | "template_type" | "qualified_identifier"
                )
            })
            && list.iter().any(|n| {
                n.child_by_field_name("value")
                    .is_some_and(|v| matches!(v.kind(), "argument_list" | "initializer_list"))
            });
        let site = ty.filter(|_| builds).map(|ty| {
            let name = self.text(Self::last(ty));
            self.t.site(node, "new", name)
        });
        let row = self.specifier(node);
        if let (Some(site), Some(row)) = (site, row) {
            self.t.fill(site, row);
        }
        let constant = children(node)
            .iter()
            .any(|n| n.kind() == "type_qualifier" && self.text(*n) == "const");
        for declarator in list {
            let value = declarator
                .child_by_field_name("value")
                .or_else(|| node.child_by_field_name("value"));
            if declarator.kind() == "init_declarator" {
                let inner = declarator.child_by_field_name("declarator");
                if let Some(binding) = inner.and_then(structured) {
                    let row = value.map_or(0, |n| self.visit(n));
                    self.bind(binding, row);
                    continue;
                }
            }
            let named = self.declared(declarator, row.unwrap_or(0));
            if let Some(function) = named.function {
                let vexing = self.cpp && row.is_some_and(|row| self.t.rows[row][0] == "T");
                if !vexing {
                    let (name, _) = self.split(named.node);
                    let (def, _) = self.callable(function, node, named.row);
                    self.within(0, |facts| facts.define(&name, "proto", None, def));
                    continue;
                }
            }
            let name = self.text(named.node);
            let mut own = named.row;
            if row.is_some() {
                // The name is in scope inside its own initializer.
                self.env.push((name, own));
                if let Some(value) = value {
                    self.visit(value);
                }
            } else {
                own = value.map_or(0, |n| self.visit(n));
                own = self.deduced(declarator, own, constant);
                self.env.push((name, own));
            }
        }
    }

    /// Type of an `auto` variable. Only references keep the const of their value.
    fn deduced(&mut self, declarator: Node<'_>, row: usize, constant: bool) -> usize {
        let inner = declarator
            .child_by_field_name("declarator")
            .filter(|_| declarator.kind() == "init_declarator")
            .unwrap_or(declarator);
        let row = if inner.kind() == "reference_declarator" {
            row
        } else {
            self.wrap("auto", row)
        };
        if constant {
            self.wrap("C", row)
        } else {
            row
        }
    }

    fn bind(&mut self, binding: Node<'_>, row: usize) {
        for (n, name) in children(binding).into_iter().enumerate() {
            let own = if row == 0 {
                0
            } else {
                self.t.add(json!(["O", row, n]))
            };
            self.env.push((self.text(name), own));
        }
    }

    /// Row of a name that is not a call.
    fn name(&mut self, node: Node<'_>) -> usize {
        let last = Self::last(node);
        let text = self.text(last);
        if node.kind() == "identifier" {
            if matches!(text, "NULL" | "nullptr") {
                return self.t.add(json!(["X", "null"]));
            }
            if let Some(row) = self.local(text) {
                return row;
            }
        }
        let row = self.looked(node);
        let site = self.t.site(node, "value", text);
        self.t.fill(site, row);
        row
    }

    fn looked(&mut self, node: Node<'_>) -> usize {
        self.owners(node);
        let (path, arguments) = self.path(node);
        if arguments.is_empty() {
            return self.t.add(json!(["I", self.scope, path]));
        }
        self.t.add(json!(["I", self.scope, path, arguments]))
    }

    fn arguments(&mut self, node: Option<Node<'_>>) -> Vec<usize> {
        node.map(children)
            .into_iter()
            .flatten()
            .filter(|n| !n.kind().starts_with("preproc"))
            .map(|n| self.visit(n))
            .collect()
    }

    fn call(&mut self, node: Node<'_>) -> usize {
        let Some(mut function) = node.child_by_field_name("function") else {
            self.block(node);
            return 0;
        };
        while function.kind() == "parenthesized_expression" {
            match function.named_child(0) {
                Some(inner) if inner.kind() != "comment" => function = inner,
                _ => break,
            }
        }
        let field = (function.kind() == "field_expression")
            .then(|| function.child_by_field_name("field"))
            .flatten();
        let last = Self::last(field.unwrap_or(function));
        let site = self.t.site(node, "calls", self.t.text(last));
        let mut target = None;
        let callee = match function.kind() {
            "identifier"
                if matches!(
                    self.t.text(function),
                    "unsigned"
                        | "signed"
                        | "int"
                        | "long"
                        | "short"
                        | "char"
                        | "bool"
                        | "float"
                        | "double"
                ) =>
            {
                self.arguments(node.child_by_field_name("arguments"));
                return self.t.add(json!(["X", self.t.text(function)]));
            }
            "identifier" => match self.local(self.t.text(function)) {
                Some(row) => {
                    if self.t.rows[row][0] == "auto" {
                        let inner = self.t.rows[row][1].as_u64().unwrap_or_default() as usize;
                        if self.t.rows[inner][0] == "&" {
                            target = self.t.rows[inner][1].as_u64().map(|n| n as usize);
                        }
                    }
                    self.t.add(json!(["V", row]))
                }
                None => self.looked(function),
            },
            "qualified_identifier" | "template_function" => self.looked(function),
            "field_expression" => self.member(function),
            "primitive_type" | "sized_type_specifier" => {
                self.arguments(node.child_by_field_name("arguments"));
                return self.t.add(json!(["X", self.t.text(function)]));
            }
            _ => {
                let row = self.visit(function);
                self.t.add(json!(["V", row]))
            }
        };
        let object = self.t.rows[callee][0] == "V";
        // `Name(x)` can convert to a type.
        let plain = matches!(
            function.kind(),
            "identifier" | "qualified_identifier" | "template_function"
        );
        if self.cpp && plain && self.local(self.t.text(function)).is_none() {
            self.class_name(function);
        }
        let arguments = self.arguments(node.child_by_field_name("arguments"));
        let row = self.t.add(json!(["K", callee, arguments]));
        self.t.fill(site, row);
        if object {
            let own = self.t.rows[callee][1].as_u64().unwrap_or_default() as usize;
            if let Some(list) = node.child_by_field_name("arguments") {
                self.operation(list, "operator()", own, &arguments);
            }
        }
        // `auto f = &g; f(x)` is reported as a call of `g`.
        if let Some(target) = target.filter(|&t| self.t.rows[t][0] == "I") {
            let site = self.t.site(node, "calls", "");
            let row = self.t.add(json!(["K", target, arguments]));
            self.t.fill(site, row);
        }
        row
    }

    /// Report an operator that a class could define, at its token.
    fn operation(&mut self, at: Node<'_>, name: &'s str, left: usize, right: &[usize]) {
        let plain = |row: usize| {
            row == 0 || matches!(self.t.rows[row][0].as_str(), Some("X" | "P" | "&" | "this"))
        };
        if !self.cpp || left == 0 || plain(left) && right.iter().all(|&r| plain(r)) {
            return;
        }
        let row = self.t.add(json!(["Q", self.scope, name, left, right]));
        self.t.mark(at, "calls", name, row);
        if name == "operator=" {
            // Without an own operator, the class has an implicit one.
            let row = self.t.add(json!(["=", row]));
            self.t.mark(at, "references", name, row);
        }
    }

    fn member(&mut self, node: Node<'_>) -> usize {
        let object = match node.child_by_field_name("argument") {
            Some(object) => {
                let row = self.visit(object);
                if object.kind() == "identifier" && self.local(self.t.text(object)).is_none() {
                    let site = self.t.site(object, "type", self.t.text(object));
                    self.t.fill(site, row);
                }
                row
            }
            None => 0,
        };
        let Some(field) = node.child_by_field_name("field") else {
            return 0;
        };
        let (path, arguments) = self.path(field);
        let mut cursor = node.walk();
        let arrow = node.children(&mut cursor).find(|n| n.kind() == "->");
        if let Some(arrow) = arrow {
            self.operation(arrow, "operator->", object, &[]);
        }
        let arrow = arrow.is_some();
        self.t.add(json!(["M", object, path, arrow, arguments]))
    }

    fn lambda(&mut self, node: Node<'_>) -> usize {
        let depth = self.env.len();
        if let Some(captures) = node.child_by_field_name("captures") {
            for capture in children(captures) {
                if capture.kind() == "lambda_capture_initializer" {
                    let value = capture
                        .child_by_field_name("right")
                        .map_or(0, |n| self.visit(n));
                    if let Some(name) = capture.child_by_field_name("left") {
                        self.env.push((self.t.text(name), value));
                    }
                }
            }
        }
        let mut result = 0;
        if let Some(declarator) = node.child_by_field_name("declarator") {
            for (name, row, _, _) in self.parameters(declarator) {
                if let Some(name) = name {
                    self.env.push((self.t.text(name), row));
                }
            }
            if let Some(ty) =
                child(declarator, "trailing_return_type").and_then(|n| n.named_child(0))
            {
                result = self.descriptor(ty);
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body);
        }
        self.env.truncate(depth);
        self.wrap("F", result)
    }

    /// Visit a statement or expression inside a function and return its row.
    fn visit(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "compound_statement" | "for_statement" | "while_statement" | "do_statement"
            | "switch_statement" | "if_statement" | "case_statement" | "condition_clause" => {
                // Declarations in a condition live as long as their statement.
                if node.kind() == "condition_clause" {
                    for inner in children(node) {
                        self.visit(inner);
                    }
                } else {
                    self.block(node);
                }
                0
            }
            "catch_clause" => {
                let depth = self.env.len();
                for (name, row, _, _) in self.parameters(node) {
                    if let Some(name) = name {
                        self.env.push((self.t.text(name), row));
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.visit(body);
                }
                self.env.truncate(depth);
                0
            }
            "for_range_loop" => {
                let depth = self.env.len();
                if let Some(first) = node.child_by_field_name("initializer") {
                    self.visit(first);
                }
                let range = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.visit(n));
                let element = self.wrap("E", range);
                let row = self.specifier(node);
                if let Some(declarator) = node.child_by_field_name("declarator") {
                    if let Some(binding) = structured(declarator) {
                        self.bind(binding, element);
                    } else {
                        let named = self.declared(declarator, row.unwrap_or(0));
                        let constant = children(node)
                            .iter()
                            .any(|n| n.kind() == "type_qualifier" && self.text(*n) == "const");
                        let own = if row.is_some() {
                            named.row
                        } else {
                            self.deduced(declarator, element, constant)
                        };
                        self.env.push((self.text(named.node), own));
                    }
                }
                if let Some(body) = node.child_by_field_name("body") {
                    self.visit(body);
                }
                self.env.truncate(depth);
                0
            }
            "declaration" | "condition_declaration" => {
                self.variables(node);
                0
            }
            "function_definition" => {
                // Unbalanced braces in macros put functions into each other.
                let mut scope = self.scope;
                while matches!(self.scopes[scope]["k"].as_str(), Some("fn" | "block")) {
                    scope = self.scopes[scope]["p"].as_u64().unwrap_or_default() as usize;
                }
                self.within(scope, |facts| facts.function(node));
                0
            }
            "class_specifier"
            | "struct_specifier"
            | "union_specifier"
            | "enum_specifier"
            | "type_definition"
            | "alias_declaration"
            | "using_declaration"
            | "namespace_alias_definition"
            | "preproc_def"
            | "preproc_function_def" => {
                self.item(node);
                0
            }
            "preproc_if" => {
                let off = node
                    .child_by_field_name("condition")
                    .is_some_and(|n| self.text(n) == "0");
                let other = node.child_by_field_name("alternative");
                let condition = node.child_by_field_name("condition");
                for inner in children(node) {
                    if (!off || other == Some(inner)) && condition != Some(inner) {
                        self.visit(inner);
                    }
                }
                0
            }
            "call_expression" => self.call(node),
            "new_expression" => {
                let ty = node.child_by_field_name("type");
                let site = ty.map(|ty| {
                    let name = self.text(Self::last(ty));
                    self.t.site(node, "new", name)
                });
                let row = ty.and_then(|n| self.ty(n)).unwrap_or(0);
                if let Some(site) = site {
                    self.t.fill(site, row);
                }
                self.arguments(node.child_by_field_name("placement"));
                self.arguments(node.child_by_field_name("arguments"));
                self.wrap("P", row)
            }
            "field_expression" => self.member(node),
            "identifier" | "qualified_identifier" | "template_function" => self.name(node),
            "this" => self.t.add(json!(["this", self.scope])),
            "parenthesized_expression" => {
                let mut row = 0;
                for inner in children(node) {
                    row = self.visit(inner);
                }
                row
            }
            "pointer_expression" => {
                let row = node
                    .child_by_field_name("argument")
                    .map_or(0, |n| self.visit(n));
                let address = node.child(0).is_some_and(|n| n.kind() == "&");
                if let Some(token) = node.child(0).filter(|_| !address) {
                    self.operation(token, "operator*", row, &[]);
                }
                self.wrap(if address { "&" } else { "*" }, row)
            }
            "subscript_expression" => {
                let row = node
                    .child_by_field_name("argument")
                    .map_or(0, |n| self.visit(n));
                let mut own = Vec::new();
                if let Some(index) = node
                    .child_by_field_name("indices")
                    .or_else(|| node.child_by_field_name("index"))
                {
                    if index.kind() == "subscript_argument_list" {
                        own = self.arguments(Some(index));
                    } else {
                        own.push(self.visit(index));
                    }
                    self.operation(index, "operator[]", row, &own);
                }
                if row == 0 {
                    return 0;
                }
                self.t.add(json!(["[]", row, own]))
            }
            "cast_expression" | "compound_literal_expression" => {
                let row = node
                    .child_by_field_name("type")
                    .map_or(0, |n| self.ty(n).unwrap_or(0));
                if let Some(value) = node.child_by_field_name("value") {
                    self.visit(value);
                }
                self.wrap("R", row)
            }
            "conditional_expression" => {
                let mut rows = Vec::new();
                for field in ["condition", "consequence", "alternative"] {
                    rows.push(node.child_by_field_name(field).map_or(0, |n| self.visit(n)));
                }
                self.t.add(json!(["?", rows[1], rows[2]]))
            }
            "assignment_expression" => {
                let left = node
                    .child_by_field_name("left")
                    .map_or(0, |n| self.visit(n));
                let right = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.visit(n));
                if let Some(name) = node.child_by_field_name("operator").and_then(operator) {
                    if let Some(token) = node.child_by_field_name("operator") {
                        self.operation(token, name, left, &[right]);
                    }
                }
                left
            }
            "binary_expression" => {
                let left = node
                    .child_by_field_name("left")
                    .map_or(0, |n| self.visit(n));
                let right = node
                    .child_by_field_name("right")
                    .map_or(0, |n| self.visit(n));
                let operator = node
                    .child_by_field_name("operator")
                    .map_or("", |n| n.kind());
                if let Some(token) = node.child_by_field_name("operator") {
                    if let Some(name) = self::operator(token) {
                        self.operation(token, name, left, &[right]);
                    }
                }
                match operator {
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" => {
                        self.t.add(json!(["b", operator, left, right, self.scope]))
                    }
                    _ => self.t.add(json!(["X", "bool"])),
                }
            }
            "unary_expression" => {
                let row = node
                    .child_by_field_name("argument")
                    .map_or(0, |n| self.visit(n));
                if let Some(token) = node.child(0) {
                    if let Some(name) = operator(token) {
                        self.operation(token, name, row, &[]);
                    }
                }
                match node.child(0).map_or("", |n| n.kind()) {
                    "!" | "not" => self.t.add(json!(["X", "bool"])),
                    _ if row == 0 => 0,
                    text => self.t.add(json!(["u", row, text, self.scope])),
                }
            }
            "update_expression" => {
                let row = node
                    .child_by_field_name("argument")
                    .map_or(0, |n| self.visit(n));
                if let Some(token) = node.child_by_field_name("operator") {
                    if let Some(name) = operator(token) {
                        // The one behind its operand has a parameter that is never used.
                        let behind = node.child(0) != Some(token);
                        let int = self.t.add(json!(["X", "int"]));
                        let right = [int];
                        self.operation(token, name, row, &right[..usize::from(behind)]);
                    }
                }
                self.wrap("auto", row)
            }
            "number_literal" => {
                let text = self.text(node);
                let kind = if text == "0" { "zero" } else { literal(text) };
                self.t.add(json!(["X", kind]))
            }
            "char_literal" => self.t.add(json!(["X", "char"])),
            "true" | "false" => self.t.add(json!(["X", "bool"])),
            "null" | "nullptr" => self.t.add(json!(["X", "null"])),
            "sizeof_expression" => {
                for inner in children(node) {
                    if inner.kind() == "type_descriptor" {
                        self.descriptor(inner);
                    } else {
                        // `sizeof(name)` reads the same for a type and a variable.
                        if let Some(name) = inner.named_child(0) {
                            if name.kind() == "identifier"
                                && self.local(self.t.text(name)).is_none()
                            {
                                self.class_name(name);
                            }
                        }
                        self.visit(inner);
                    }
                }
                self.t.add(json!(["X", "unsigned long"]))
            }
            "string_literal" | "concatenated_string" | "raw_string_literal" => {
                let char = self.t.add(json!(["X", "char"]));
                let char = self.wrap("C", char);
                self.wrap("P", char)
            }
            "lambda_expression" => self.lambda(node),
            "type_descriptor" => self.descriptor(node),
            "comma_expression" => {
                let mut row = 0;
                for inner in children(node) {
                    row = self.visit(inner);
                }
                row
            }
            "field_initializer" => {
                // The name can be one of a base class.
                if let Some(name) = node.named_child(0).filter(|_| self.cpp) {
                    self.owners(name);
                    self.class_name(name);
                }
                for inner in children(node).into_iter().skip(1) {
                    self.arguments(Some(inner));
                }
                0
            }
            "labeled_statement" | "goto_statement" | "field_designator" => {
                for inner in children(node) {
                    if inner.kind() != "statement_identifier" && inner.kind() != "field_identifier"
                    {
                        self.visit(inner);
                    }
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

/// Macros of test frameworks that name a fixture class, and its position.
fn fixture(name: &str) -> Option<usize> {
    if name.bytes().any(|b| b.is_ascii_lowercase()) || !name.contains("TEST") {
        return None;
    }
    if name.starts_with("BOOST_FIXTURE") {
        return Some(1);
    }
    (["TEST_F", "TEST_P", "TYPED_TEST"]
        .iter()
        .any(|t| name.ends_with(t))
        || ["FIXTURE", "TYPED_TEST_P", "METHOD"]
            .iter()
            .any(|t| name.contains(t)))
    .then_some(0)
}

/// Type of a number by its form and suffix.
fn literal(text: &str) -> &'static str {
    let text = text.to_ascii_lowercase();
    let hex = text.starts_with("0x");
    if !hex && text.contains(['.', 'e']) {
        return match text.as_bytes().last() {
            Some(b'f') => "float",
            Some(b'l') => "long double",
            _ => "double",
        };
    }
    let suffix = &text[text.trim_end_matches(['u', 'l', 'z']).len()..];
    match (suffix.contains('u'), suffix.matches('l').count()) {
        (true, 0) => "unsigned",
        (true, 1) => "unsigned long",
        (true, _) => "unsigned long long",
        (false, 0) => "int",
        (false, 1) => "long",
        (false, _) => "long long",
    }
}

/// Name of the function that defines an operator. `&&`, `||` and `,` are rare.
fn operator(token: Node<'_>) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "operator+",
        "operator-",
        "operator*",
        "operator/",
        "operator%",
        "operator&",
        "operator|",
        "operator^",
        "operator~",
        "operator!",
        "operator<<",
        "operator>>",
        "operator==",
        "operator!=",
        "operator<",
        "operator>",
        "operator<=",
        "operator>=",
        "operator=",
        "operator+=",
        "operator-=",
        "operator*=",
        "operator/=",
        "operator%=",
        "operator&=",
        "operator|=",
        "operator^=",
        "operator<<=",
        "operator>>=",
        "operator++",
        "operator--",
    ];
    NAMES
        .iter()
        .find(|n| &n["operator".len()..] == token.kind())
        .copied()
}

/// `auto [a, b]`, also behind a reference.
fn structured<'t>(mut node: Node<'t>) -> Option<Node<'t>> {
    while node.kind() == "reference_declarator" {
        node = node.named_child(0)?;
    }
    (node.kind() == "structured_binding_declarator").then_some(node)
}

/// A parameter type without qualification and spelling variants.
fn plain(shape: &str) -> String {
    let mut result = String::new();
    let mut words: Vec<&str> = Vec::new();
    let mut constant = false;
    for word in shape
        .split_inclusive(|c: char| c != '_' && !c.is_alphanumeric())
        .flat_map(|part| {
            let end = part
                .trim_end_matches(|c: char| c != '_' && !c.is_alphanumeric())
                .len();
            [&part[..end], &part[end..]]
        })
        .map(str::trim)
        .filter(|w| !w.is_empty())
    {
        match word {
            // A const pointer is no part of a signature.
            "const" if words.last() == Some(&"*") => {}
            "const" => constant = true,
            "struct" | "class" | "enum" | "union" | "typename" | "volatile" | "register" => {}
            ":" => {
                // Drop the qualifier in front.
                while words
                    .last()
                    .is_some_and(|w| w.starts_with(|c: char| c == '_' || c.is_alphanumeric()))
                {
                    words.pop();
                }
            }
            _ => words.push(word),
        }
    }
    for word in words {
        result.push_str(word);
        result.push(' ');
    }
    // `T x[]` is a pointer, and a const value is no part of a signature.
    let result = result.replace("[ ]", "*").replace("[]", "*");
    if constant && result.contains(['*', '&']) {
        format!("const {result}")
    } else {
        result
    }
}
