// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types and values of one JavaScript or TypeScript file as rows, for `check`.
//!
//! A row has a tag and the numbers of other rows. Row 0 is unknown. Types and values share
//! the rows, because both stand for a type. The rows lie one after the other in `cells`,
//! each behind its size, and the place of the size is the number of the row. A list for
//! each row would take twice the memory.
//!   n name [args]          a type by name          q row name [args]  a type behind a namespace
//!   g name constraint      a type parameter        k name             a primitive type
//!   s text                 a string literal        im module          a module
//!   | rows   & rows        union, intersection     a row              an array
//!   u [[row, flags]]       a tuple                 al [rows]          an array literal
//!   f [parameters of types] [parameters] result line       a function, `nf` a constructor
//!   o [members] [spreads]  an object type or literal
//!   tq row                 the type of a value     ix row row         an indexed type
//!   ko row                 the keys of a type      is parameter row   a type guard
//!   v name   l number      a name of the file, a local variable
//!   d key                  a class or function in a nested scope
//!   m row name             a member                e row row          an element by index
//!   it row                 what a loop yields      w row              an awaited value
//!   pr row                 a promise               xp name module     a name in `export {}`
//!   () callee [args] [type args]                   nw ...             a call, `new`
//!   th key static          `this`                  su key static      `super`
//!   in class row           a value after `instanceof`
//!   gd call argument row   a value after a type guard was true
//!   ds row name text       a value whose member has this literal. A last cell `true` in
//!                          `in`, `gd` and `ds` stands for a check that was false
//!   ar call argument       the type that a call expects   jx row      the props of a component
//!   cm row name  ce row number  cr row   the expected member, element and result
//!   cp row number          a parameter of the expected function
use crate::value::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Deeper code is left out.
const MAX_DEPTH: usize = 180;
const MAX_ROWS: usize = 200_000;

pub const OPTIONAL: u64 = 1;
pub const METHOD: u64 = 2;
pub const STATIC: u64 = 4;
pub const ACCESSOR: u64 = 8;
pub const REST: u64 = 16;
/// A method with a body.
pub const BODY: u64 = 32;

/// Line, column, name, kind and row of a member that is called or read.
pub type Site = (u64, u64, String, &'static str, usize);

#[derive(Clone)]
enum Name {
    /// A variable by its number.
    Local(usize),
    /// A class, function or type in a nested scope, by its key.
    Nested(String),
    /// A type of a nested scope, which has no value.
    NestedType,
    /// A value by its row, for a narrowed variable.
    Row(usize),
    /// Declared at the top of the file, or imported.
    Top,
}

#[derive(Default)]
struct Scope<'a> {
    names: HashMap<&'a str, Name>,
    types: HashMap<&'a str, String>,
    /// Type parameters with the row of their constraint.
    generics: HashMap<&'a str, usize>,
    /// The class of `this`, and whether it is the class itself.
    this: Option<Option<(String, bool)>>,
    /// Narrowed members such as `this.a.b`, by their text.
    paths: HashMap<&'a str, usize>,
    /// Whether this is a function, in which outer `paths` do not hold.
    function: bool,
}

impl Scope<'_> {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && self.paths.is_empty()
    }
}

/// What a function returns so far.
#[derive(Default)]
struct Returns {
    rows: Vec<usize>,
    yields: bool,
    expected: usize,
}

struct Reader<'a> {
    source: &'a str,
    lines: Vec<usize>,
    rows: Vec<Value>,
    known: HashMap<String, usize>,
    /// Row of each variable, and whether its writes count.
    vars: Vec<Vec<usize>>,
    typed: HashSet<usize>,
    scopes: Vec<Scope<'a>>,
    returns: Vec<Returns>,
    decls: Map,
    /// Keys of the declarations at the top of the file, or in a namespace.
    tops: Vec<HashMap<&'a str, Vec<String>>>,
    values: HashMap<usize, usize>,
    sites: Vec<Site>,
    spaces: Map,
    defaults: Vec<Value>,
    depth: usize,
    script: bool,
    vars_used: bool,
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn has(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|c| c.kind() == kind)
}

fn is_function(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "arrow_function"
            | "function_expression"
            | "function"
            | "generator_function"
            | "method_definition"
            | "function_declaration"
            | "generator_function_declaration"
    )
}

/// Whether an expression is a variable or a member of one, which a check can narrow.
fn path(mut node: Node<'_>) -> bool {
    while node.kind() == "member_expression" {
        match field(node, "object") {
            Some(object) => node = object,
            None => return false,
        }
    }
    matches!(node.kind(), "identifier" | "this")
}

fn line(node: Node<'_>) -> u64 {
    node.start_position().row as u64 + 1
}

/// Whether nothing after this statement runs.
fn leaves(node: Node<'_>) -> bool {
    match node.kind() {
        "return_statement" | "throw_statement" | "continue_statement" | "break_statement" => true,
        "statement_block" => children(node).last().is_some_and(|n| leaves(*n)),
        _ => false,
    }
}

impl<'a> Reader<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        &self.source[node.byte_range()]
    }

    fn row(&mut self, row: Value) -> usize {
        let key = row.to_string();
        if let Some(at) = self.known.get(&key) {
            return *at;
        }
        self.known.insert(key, self.rows.len());
        self.fresh(row)
    }

    fn fresh(&mut self, row: Value) -> usize {
        self.rows.push(row);
        self.rows.len() - 1
    }

    fn step(&mut self, tag: &str, of: usize) -> usize {
        match of {
            0 => 0,
            _ => self.row(json!([tag, of])),
        }
    }

    /// Alternatives. An unknown one stays, so that nothing is certain.
    fn any(&mut self, mut rows: Vec<usize>) -> usize {
        rows.sort_unstable();
        rows.dedup();
        match rows[..] {
            [] => self.primitive("undefined"),
            [one] => one,
            _ => self.row(json!(["|", rows])),
        }
    }

    fn primitive(&mut self, name: &str) -> usize {
        self.row(json!(["k", name]))
    }

    fn key(&self, node: Node<'_>, name: &str) -> String {
        format!("{name}@{}", line(node))
    }

    fn scope(&mut self) -> &mut Scope<'a> {
        self.scopes.last_mut().expect("the scope of the file")
    }

    fn within<T>(&mut self, scope: Scope<'a>, run: impl FnOnce(&mut Self) -> T) -> T {
        self.scopes.push(scope);
        let result = run(self);
        self.scopes.pop();
        result
    }

    // Types

    fn generics(&mut self, owner: Node<'a>) -> Vec<Value> {
        let Some(list) = field(owner, "type_parameters") else {
            return Vec::new();
        };
        let list = children(list);
        // A parameter can be used in the constraint of another.
        for node in &list {
            if let Some(name) = field(*node, "name") {
                let name = self.text(name);
                self.scope().generics.insert(name, 0);
            }
        }
        let mut found = Vec::new();
        for node in list {
            let Some(name) = field(node, "name") else {
                continue;
            };
            let name = self.text(name);
            let mut bound = |field_name: &str| {
                let ty = field(node, field_name).and_then(|n| n.named_child(0));
                ty.map_or(0, |ty| self.ty(ty))
            };
            let (constraint, default) = (bound("constraint"), bound("value"));
            self.scope().generics.insert(name, constraint);
            found.push(json!([name, constraint, default]));
        }
        found
    }

    fn named(&mut self, name: &'a str, args: Vec<usize>) -> usize {
        for at in (0..self.scopes.len()).rev() {
            if let Some(constraint) = self.scopes[at].generics.get(name) {
                let constraint = *constraint;
                return self.row(json!(["g", name, constraint]));
            }
            if let Some(key) = self.scopes[at].types.get(name) {
                let key = key.clone();
                return self.row(json!(["n", key, args]));
            }
        }
        self.row(json!(["n", name, args]))
    }

    fn annotation(&mut self, node: Node<'a>) -> Option<usize> {
        let ty = field(node, "type")?;
        Some(self.unwrap(ty))
    }

    fn unwrap(&mut self, ty: Node<'a>) -> usize {
        match ty.kind() {
            "type_annotation"
            | "type_predicate_annotation"
            | "asserts_annotation"
            | "omitting_type_annotation"
            | "adding_type_annotation"
            | "opting_type_annotation" => ty.named_child(0).map_or(0, |ty| self.ty(ty)),
            _ => self.ty(ty),
        }
    }

    fn type_arguments(&mut self, node: Node<'a>) -> Option<Vec<usize>> {
        let list = field(node, "type_arguments")?;
        Some(children(list).into_iter().map(|n| self.ty(n)).collect())
    }

    fn ty(&mut self, node: Node<'a>) -> usize {
        if self.depth > MAX_DEPTH || node.is_error() {
            return 0;
        }
        self.depth += 1;
        let row = self.ty_inner(node).unwrap_or(0);
        self.depth -= 1;
        row
    }

    fn ty_inner(&mut self, node: Node<'a>) -> Option<usize> {
        Some(match node.kind() {
            "type_identifier" | "identifier" => {
                let name = self.text(node);
                self.named(name, Vec::new())
            }
            "predefined_type" => match self.text(node) {
                "any" | "unknown" => 0,
                name => self.primitive(name),
            },
            "generic_type" => {
                let name = field(node, "name")?;
                let args = self.type_arguments(node)?;
                if name.kind() == "nested_type_identifier" {
                    return self.qualified(name, args);
                }
                let name = self.text(name);
                self.named(name, args)
            }
            "nested_type_identifier" => return self.qualified(node, Vec::new()),
            "parenthesized_type" | "readonly_type" | "optional_type" | "rest_type" => {
                self.ty(node.named_child(0)?)
            }
            "union_type" | "intersection_type" => {
                let tag = if node.kind() == "union_type" {
                    "|"
                } else {
                    "&"
                };
                let mut rows = Vec::new();
                let mut pending = vec![node];
                // `a | b | c` nests to the left.
                while let Some(part) = pending.pop() {
                    if part.kind() == node.kind() {
                        pending.extend(children(part).into_iter().rev());
                    } else {
                        rows.push(self.ty(part));
                    }
                }
                match rows[..] {
                    [one] => one,
                    _ => self.row(json!([tag, rows])),
                }
            }
            "array_type" => {
                let of = self.ty(node.named_child(0)?);
                self.row(json!(["a", of]))
            }
            "tuple_type" => {
                let mut items = Vec::new();
                for item in children(node) {
                    let mut flags = 0;
                    let mut ty = item;
                    if matches!(
                        item.kind(),
                        "required_parameter"
                            | "optional_parameter"
                            | "tuple_parameter"
                            | "optional_tuple_parameter"
                    ) {
                        if item.kind().starts_with("optional") {
                            flags |= OPTIONAL;
                        }
                        let name = field(item, "pattern").or_else(|| field(item, "name"));
                        if name.is_some_and(|n| n.kind() == "rest_pattern") {
                            flags |= REST;
                        }
                        ty = field(item, "type")?;
                    }
                    match item.kind() {
                        "optional_type" => flags |= OPTIONAL,
                        "rest_type" => flags |= REST,
                        _ => (),
                    }
                    let ty = self.unwrap(ty);
                    items.push(json!([ty, flags]));
                }
                self.row(json!(["u", items]))
            }
            "function_type" => self.signature(node, "f", "return_type"),
            "constructor_type" => self.signature(node, "nf", "type"),
            "object_type" => return self.object_type(node),
            "literal_type" => {
                let value = node.named_child(0)?;
                match value.kind() {
                    "string" => self.string(value),
                    "null" => self.primitive("null"),
                    "undefined" => self.primitive("undefined"),
                    "true" | "false" => self.primitive("boolean"),
                    _ => self.primitive("number"),
                }
            }
            "template_literal_type" => self.primitive("string"),
            "this_type" => self.row(json!(["g", "this", 0])),
            "type_query" => {
                let value = node.named_child(0)?;
                let row = match value.kind() {
                    "call_expression" => self.imported(value),
                    _ => self.value(value),
                };
                return Some(self.step("tq", row));
            }
            "call_expression" => self.imported(node),
            "member_expression" => return self.qualified(node, Vec::new()),
            "index_type_query" => {
                let of = self.ty(node.named_child(0)?);
                return Some(self.step("ko", of));
            }
            "lookup_type" => {
                let of = self.ty(node.named_child(0)?);
                let key = self.ty(node.named_child(1)?);
                if of == 0 {
                    return None;
                }
                self.row(json!(["ix", of, key]))
            }
            "type_predicate" => {
                let name = self.text(field(node, "name")?);
                let ty = self.unwrap(field(node, "type")?);
                self.row(json!(["is", name, ty]))
            }
            _ => return None,
        })
    }

    /// `import('./a')` in a type.
    fn imported(&mut self, call: Node<'a>) -> usize {
        let function = field(call, "function");
        let spec = field(call, "arguments").and_then(|list| list.named_child(0));
        match (function, spec) {
            (Some(function), Some(spec)) if function.kind() == "import" => {
                match self.literal(spec) {
                    Some(spec) => self.row(json!(["im", spec])),
                    None => 0,
                }
            }
            _ => 0,
        }
    }

    fn qualified(&mut self, node: Node<'a>, args: Vec<usize>) -> Option<usize> {
        let owner = field(node, "module").or_else(|| field(node, "object"))?;
        let name = field(node, "name").or_else(|| field(node, "property"))?;
        let name = self.text(name);
        let owner = match owner.kind() {
            "nested_identifier" | "nested_type_identifier" | "member_expression" => {
                self.qualified(owner, Vec::new())?
            }
            "call_expression" => self.imported(owner),
            _ => {
                let name = self.text(owner);
                self.row(json!(["v", name]))
            }
        };
        (owner != 0).then(|| self.row(json!(["q", owner, name, args])))
    }

    fn literal(&self, node: Node<'_>) -> Option<&'a str> {
        let text = self.text(node);
        let inner = text.get(1..text.len().checked_sub(1)?)?;
        (node.kind() == "string" && !inner.contains('\\')).then_some(inner)
    }

    fn string(&mut self, node: Node<'a>) -> usize {
        match self.literal(node).filter(|t| t.len() < 80) {
            Some(text) => self.row(json!(["s", text])),
            None => self.primitive("string"),
        }
    }

    /// A signature without a body.
    fn signature(&mut self, node: Node<'a>, tag: &str, result: &str) -> usize {
        self.within(Scope::default(), |this| {
            let generics = this.generics(node);
            let parameters = this.parameters(node, 0);
            let result = field(node, result).map_or(0, |ty| this.unwrap(ty));
            this.row(json!([tag, generics, parameters, result, line(node)]))
        })
    }

    fn object_type(&mut self, node: Node<'a>) -> Option<usize> {
        let items = children(node);
        if let [only] = items[..] {
            let clause = children(only)
                .into_iter()
                .find(|n| n.kind() == "mapped_type_clause");
            if let Some(clause) = clause.filter(|_| only.kind() == "index_signature") {
                return self.mapped(only, clause);
            }
        }
        let members = self.members(node, None);
        let members = self.listed(members);
        Some(self.row(json!(["o", members, []])))
    }

    /// `{ [K in keyof T]: T[K] }` has the members of `T`, and a record those of its value.
    fn mapped(&mut self, signature: Node<'a>, clause: Node<'a>) -> Option<usize> {
        let name = self.text(field(clause, "name")?);
        let keys = field(clause, "type")?;
        let value = field(signature, "type")?;
        let value = if value.kind().ends_with("annotation") {
            value.named_child(0)?
        } else {
            value
        };
        if keys.kind() == "index_type_query" && value.kind() == "lookup_type" {
            let of = keys.named_child(0)?;
            let same = self.text(value.named_child(0)?) == self.text(of)
                && self.text(value.named_child(1)?) == name;
            return same.then(|| self.ty(of));
        }
        let mut scope = Scope::default();
        scope.generics.insert(name, 0);
        let value = self.within(scope, |this| this.ty(value));
        Some(self.row(json!(["o", [["[]", value, 0, 0]], []])))
    }

    // Declarations

    /// Members of a class, interface or object type: name, row, flags and line.
    fn members(&mut self, body: Node<'a>, class: Option<&str>) -> Vec<(String, usize, u64, u64)> {
        let mut found = Vec::new();
        for item in children(body) {
            let item = match item.kind() {
                "export_statement" => field(item, "declaration").unwrap_or(item),
                _ => item,
            };
            let kind = item.kind();
            let name = field(item, "name").or_else(|| field(item, "property"));
            let mut flags = 0;
            if has(item, "?") {
                flags |= OPTIONAL;
            }
            let fixed = has(item, "static");
            if fixed {
                flags |= STATIC;
            }
            let (name, row) = match kind {
                "call_signature" => ("()", self.signature(item, "f", "return_type")),
                "construct_signature" => ("new", self.signature(item, "nf", "type")),
                "index_signature" => {
                    let ty = field(item, "type").map_or(0, |ty| self.unwrap(ty));
                    ("[]", ty)
                }
                "class_static_block" => {
                    let scope = Scope {
                        this: Some(class.map(|c| (c.to_owned(), true))),
                        ..Scope::default()
                    };
                    self.within(scope, |this| this.visit(item));
                    continue;
                }
                _ => {
                    let Some(key) = name else {
                        self.visit(item);
                        continue;
                    };
                    let text = match key.kind() {
                        "string" => self.literal(key),
                        "computed_property_name" => {
                            self.visit(key);
                            None
                        }
                        _ => Some(self.text(key)),
                    };
                    let row = match kind {
                        "property_signature" => self.annotation(item).unwrap_or(0),
                        "method_signature" | "abstract_method_signature" => {
                            flags |= METHOD;
                            if has(item, "get") || has(item, "set") {
                                flags |= ACCESSOR;
                            }
                            self.signature(item, "f", "return_type")
                        }
                        "method_definition" => {
                            flags |= METHOD | BODY;
                            let set = has(item, "set");
                            if has(item, "get") || set {
                                flags |= ACCESSOR;
                            }
                            let this = Some(class.map(|c| (c.to_owned(), fixed)));
                            self.function(item, 0, this)
                        }
                        "public_field_definition" | "field_definition" => {
                            let this = Some(class.map(|c| (c.to_owned(), fixed)));
                            let scope = Scope {
                                this,
                                ..Scope::default()
                            };
                            self.within(scope, |this| this.initial(item))
                        }
                        _ => 0,
                    };
                    if text == Some("constructor") && kind != "property_signature" {
                        let parameters = field(item, "parameters");
                        for (at, node) in parameters
                            .map(children)
                            .unwrap_or_default()
                            .iter()
                            .enumerate()
                        {
                            if has(*node, "accessibility_modifier")
                                || has(*node, "readonly")
                                || has(*node, "override_modifier")
                            {
                                let name = field(*node, "pattern").map(|p| self.text(p));
                                let ty = self.rows[row][2][at][1].as_u64().unwrap_or(0);
                                if let Some(name) = name {
                                    found.push((name.to_owned(), ty as usize, 0, line(*node)));
                                }
                            }
                        }
                    }
                    let Some(text) = text else { continue };
                    (text, row)
                }
            };
            found.push((name.to_owned(), row, flags, line(item)));
        }
        found
    }

    fn listed(&self, members: Vec<(String, usize, u64, u64)>) -> Vec<Value> {
        let row = |(name, row, flags, line)| json!([name, row, flags, line]);
        members.into_iter().map(row).collect()
    }

    fn class(&mut self, node: Node<'a>) -> String {
        let name = field(node, "name").map_or("", |n| self.text(n));
        let key = self.key(node, name);
        let mut scope = Scope::default();
        if node.kind() == "class" && !name.is_empty() {
            scope.names.insert(name, Name::Nested(key.clone()));
            scope.types.insert(name, key.clone());
        }
        self.within(scope, |this| {
            let generics = this.generics(node);
            let mut parent = 0;
            let mut args = Vec::new();
            let mut contracts = Vec::new();
            for heritage in children(node) {
                if heritage.kind() != "class_heritage" {
                    if heritage.kind() == "decorator" {
                        this.visit(heritage);
                    }
                    continue;
                }
                for clause in children(heritage) {
                    match clause.kind() {
                        "extends_clause" => {
                            parent = field(clause, "value").map_or(0, |v| {
                                this.visit(v);
                                this.value(v)
                            });
                            args = this.type_arguments(clause).unwrap_or_default();
                        }
                        "implements_clause" => {
                            contracts.extend(children(clause).into_iter().map(|t| this.ty(t)));
                        }
                        _ => {
                            this.visit(clause);
                            parent = this.value(clause);
                        }
                    }
                }
                if parent == 0 {
                    // A class that is not known has unknown members.
                    parent = this.row(json!(["x"]));
                }
            }
            let members = match field(node, "body") {
                Some(body) => this.members(body, Some(&key)),
                None => Vec::new(),
            };
            let members = this.listed(members);
            let decl = json!(["c", generics, parent, args, contracts, members]);
            this.decls.insert(key.clone(), decl);
        });
        key
    }

    fn interface(&mut self, node: Node<'a>, name: &str) {
        let key = self.key(node, name);
        self.within(Scope::default(), |this| {
            let generics = this.generics(node);
            let mut parents = Vec::new();
            for clause in children(node) {
                if clause.kind().starts_with("extends_") {
                    parents.extend(children(clause).into_iter().map(|t| this.ty(t)));
                }
            }
            let members = field(node, "body").map_or(Vec::new(), |b| this.members(b, None));
            let members = this.listed(members);
            this.decls
                .insert(key, json!(["i", generics, parents, members]));
        });
    }

    /// Names that the statements of a block declare.
    fn declare(&mut self, statements: &[Node<'a>], top: bool) {
        for statement in statements {
            let mut node = *statement;
            while matches!(node.kind(), "export_statement" | "ambient_declaration") {
                match field(node, "declaration").or_else(|| children(node).pop()) {
                    Some(inner) => node = inner,
                    None => break,
                }
            }
            match node.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    for item in children(node) {
                        if let Some(pattern) = field(item, "name") {
                            self.bind(pattern, top);
                        }
                    }
                }
                "import_statement" => self.imports(node),
                "import_alias" => {
                    if let Some(name) = node.named_child(0) {
                        let name = self.text(name);
                        self.scope().names.insert(name, Name::Top);
                    }
                }
                "class_declaration"
                | "abstract_class_declaration"
                | "function_declaration"
                | "generator_function_declaration"
                | "function_signature"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration"
                | "internal_module"
                | "module" => {
                    let Some(name) = field(node, "name") else {
                        continue;
                    };
                    let name = match name.kind() {
                        "string" => match self.literal(name) {
                            Some(name) => name,
                            None => continue,
                        },
                        _ => self.text(name),
                    };
                    let key = self.key(node, name);
                    let ty = matches!(
                        node.kind(),
                        "interface_declaration" | "type_alias_declaration"
                    );
                    let class = node.kind().ends_with("class_declaration");
                    if top {
                        if !ty {
                            self.scope().names.insert(name, Name::Top);
                        }
                        let tops = self.tops.last_mut().expect("the names of the file");
                        tops.entry(name).or_default().push(key);
                    } else {
                        if ty || class || node.kind() == "enum_declaration" {
                            self.scope().types.insert(name, key.clone());
                        }
                        let slot = if ty {
                            Name::NestedType
                        } else {
                            Name::Nested(key)
                        };
                        if !ty || !self.scope().names.contains_key(name) {
                            self.scope().names.insert(name, slot);
                        }
                    }
                }
                _ => (),
            }
        }
    }

    fn imports(&mut self, statement: Node<'a>) {
        let mut pending = vec![statement];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "import_specifier" => {
                    let name = field(node, "alias").or_else(|| field(node, "name"));
                    if let Some(name) = name {
                        let name = self.text(name);
                        self.scope().names.insert(name, Name::Top);
                    }
                }
                "identifier" => {
                    let name = self.text(node);
                    self.scope().names.insert(name, Name::Top);
                }
                "string" => (),
                _ => pending.extend(children(node)),
            }
        }
    }

    /// Number of a new variable for each name of a pattern.
    fn bind(&mut self, pattern: Node<'a>, top: bool) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                let name = self.text(pattern);
                let again = matches!(self.scope().names.get(name), Some(Name::Local(_)));
                // `var a` twice is one variable.
                if again {
                    return;
                }
                let number = self.vars.len();
                self.vars.push(Vec::new());
                self.scope().names.insert(name, Name::Local(number));
                if top {
                    let key = self.key(pattern, name);
                    let tops = self.tops.last_mut().expect("the names of the file");
                    tops.entry(name).or_default().push(key.clone());
                    self.decls.insert(key, json!(["v", number]));
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                for item in children(pattern) {
                    self.bind(item, top);
                }
            }
            "pair_pattern" => {
                if let Some(value) = field(pattern, "value") {
                    self.bind(value, top);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = field(pattern, "left") {
                    self.bind(left, top);
                }
            }
            _ => (),
        }
    }

    /// Give the names of a pattern the parts of a value.
    fn assign(&mut self, pattern: Node<'a>, row: usize) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                let name = self.text(pattern);
                for scope in self.scopes.iter().rev() {
                    if let Some(name) = scope.names.get(name) {
                        if let Name::Local(number) = name {
                            self.vars[*number].push(row);
                        }
                        return;
                    }
                }
            }
            "object_pattern" => {
                for item in children(pattern) {
                    match item.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let name = self.text(item);
                            let part = self.member(row, name);
                            self.assign(item, part);
                        }
                        "pair_pattern" => {
                            let (Some(key), Some(value)) =
                                (field(item, "key"), field(item, "value"))
                            else {
                                continue;
                            };
                            let part = match key.kind() {
                                "property_identifier" => {
                                    let name = self.text(key);
                                    self.member(row, name)
                                }
                                _ => {
                                    self.visit(key);
                                    0
                                }
                            };
                            self.assign(value, part);
                        }
                        "object_assignment_pattern" => {
                            let (Some(left), Some(right)) =
                                (field(item, "left"), field(item, "right"))
                            else {
                                continue;
                            };
                            self.visit(right);
                            let name = self.text(left);
                            let part = self.member(row, name);
                            self.assign(left, part);
                        }
                        _ => self.assign(item, 0),
                    }
                }
            }
            "array_pattern" => {
                let mut at = 0;
                // A hole has no node, only its comma.
                for item in pattern.children(&mut pattern.walk()) {
                    if item.kind() == "," {
                        at += 1;
                    } else if item.is_named() && item.kind() != "comment" {
                        let part = if item.kind() == "rest_pattern" || row == 0 {
                            0
                        } else {
                            self.row(json!(["ce", row, at]))
                        };
                        self.assign(item, part);
                    }
                }
            }
            "assignment_pattern" => {
                if let (Some(left), Some(right)) = (field(pattern, "left"), field(pattern, "right"))
                {
                    self.visit(right);
                    let row = match row {
                        // The type of a parameter without one is that of its default.
                        0 => self.value(right),
                        _ => row,
                    };
                    self.assign(left, row);
                }
            }
            "rest_pattern" => {
                if let Some(inner) = pattern.named_child(0) {
                    self.assign(inner, 0);
                }
            }
            _ => self.visit(pattern),
        }
    }

    fn member(&mut self, row: usize, name: &str) -> usize {
        match row {
            0 => 0,
            _ => self.row(json!(["m", row, name])),
        }
    }

    /// The written type of a declarator or field, or that of its value.
    fn initial(&mut self, node: Node<'a>) -> usize {
        let ty = self.annotation(node);
        let Some(value) = field(node, "value") else {
            return ty.unwrap_or(0);
        };
        self.expect(value, ty.unwrap_or(0));
        self.visit(value);
        match ty {
            Some(ty) => ty,
            None => self.value(value),
        }
    }

    /// Name, type and flags of each parameter. `expected` is the type of the function.
    fn parameters(&mut self, node: Node<'a>, expected: usize) -> Vec<Value> {
        let single = field(node, "parameter");
        let list = field(node, "parameters").map_or(Vec::new(), children);
        let mut found = Vec::new();
        for item in single.into_iter().chain(list) {
            let pattern = field(item, "pattern").unwrap_or(item);
            if self.text(pattern) == "this" {
                continue;
            }
            let mut flags = 0;
            if item.kind() == "optional_parameter"
                || field(item, "value").is_some()
                || item.kind() == "assignment_pattern"
            {
                flags |= OPTIONAL;
            }
            if pattern.kind() == "rest_pattern" {
                flags |= REST;
            }
            let written = self.annotation(item);
            let row = match written {
                Some(row) => row,
                None => match field(item, "value").or_else(|| {
                    (item.kind() == "assignment_pattern").then(|| field(item, "right"))?
                }) {
                    Some(value) if expected == 0 => self.value(value),
                    _ if expected == 0 => 0,
                    _ => {
                        let tag = if flags & REST != 0 { "cs" } else { "cp" };
                        self.row(json!([tag, expected, found.len()]))
                    }
                },
            };
            let name = self.text(pattern);
            let name = if pattern.kind() == "identifier" {
                name
            } else {
                ""
            };
            // Whether the context decides the type.
            let open = written.is_none() && flags & OPTIONAL == 0;
            found.push(json!([name, row, flags, open]));
        }
        found
    }

    /// Row of a function with a body, which this visits.
    fn function(
        &mut self,
        node: Node<'a>,
        expected: usize,
        this: Option<Option<(String, bool)>>,
    ) -> usize {
        if self.depth > MAX_DEPTH {
            return 0;
        }
        let arrow = node.kind() == "arrow_function";
        let this = if arrow { None } else { this.or(Some(None)) };
        let scope = Scope {
            this,
            function: true,
            ..Scope::default()
        };
        self.within(scope, |own| {
            if let Some(name) = field(node, "name").filter(|_| node.kind().ends_with("expression"))
            {
                let name = own.text(name);
                own.scope().names.insert(name, Name::Row(0));
            }
            let generics = own.generics(node);
            let parameters = own.parameters(node, expected);
            let list = field(node, "parameters").map_or(Vec::new(), children);
            let list = field(node, "parameter").into_iter().chain(list);
            let mut number = 0;
            for item in list {
                let pattern = field(item, "pattern").unwrap_or(item);
                if own.text(pattern) == "this" {
                    continue;
                }
                let row = parameters[number][1].as_u64().unwrap_or(0) as usize;
                number += 1;
                own.bind(pattern, false);
                if pattern.kind() == "rest_pattern" {
                    if let Some(inner) = pattern.named_child(0) {
                        own.assign(inner, row);
                    }
                } else if item.kind() == "assignment_pattern" {
                    if let Some(right) = field(item, "right") {
                        own.visit(right);
                    }
                    if let Some(left) = field(item, "left") {
                        own.assign(left, row);
                    }
                } else {
                    own.assign(pattern, row);
                    if let Some(value) = field(item, "value") {
                        own.expect(value, row);
                        own.visit(value);
                    }
                }
                own.fix(pattern);
                for part in children(item) {
                    if part.kind() == "decorator" {
                        own.visit(part);
                    }
                }
            }
            let written = field(node, "return_type").map(|ty| own.unwrap(ty));
            let wrapped = has(node, "async");
            let stream = has(node, "*") || node.kind().starts_with("generator");
            let mut result = match written {
                Some(row) => row,
                None if expected != 0 => own.row(json!(["cr", expected])),
                None => 0,
            };
            if stream {
                result = 0;
            } else if wrapped {
                result = own.step("w", result);
            }
            own.returns.push(Returns {
                expected: result,
                ..Returns::default()
            });
            let body = field(node, "body");
            if let Some(body) = body {
                if own.vars_used {
                    own.hoist(body);
                }
                if body.kind() == "statement_block" {
                    own.block(body);
                } else {
                    own.expect(body, result);
                    own.visit(body);
                    let row = own.value(body);
                    own.returns.last_mut().expect("pushed above").rows.push(row);
                }
            }
            let returns = own.returns.pop().unwrap_or_default();
            let result = match written {
                Some(row) => row,
                None if body.is_none() || stream || returns.yields => 0,
                None => {
                    let row = own.any(returns.rows);
                    if wrapped {
                        own.step("pr", row)
                    } else {
                        row
                    }
                }
            };
            own.row(json!(["f", generics, parameters, result, line(node)]))
        })
    }

    /// `var` of nested blocks.
    fn hoist(&mut self, body: Node<'a>) {
        let mut pending = vec![body];
        while let Some(node) = pending.pop() {
            for item in children(node) {
                if item.kind() == "variable_declaration" {
                    self.declare(&[item], false);
                }
                if item.kind().ends_with("statement")
                    || matches!(
                        item.kind(),
                        "statement_block"
                            | "else_clause"
                            | "catch_clause"
                            | "finally_clause"
                            | "switch_body"
                            | "switch_case"
                            | "switch_default"
                    )
                {
                    pending.push(item);
                }
            }
        }
    }

    /// Later writes do not change a variable with a written type.
    fn fix(&mut self, pattern: Node<'a>) {
        if pattern.kind() == "identifier" {
            let name = self.text(pattern);
            let found = self.scopes.iter().rev().find_map(|s| s.names.get(name));
            if let Some(Name::Local(number)) = found {
                self.typed.insert(*number);
            }
        }
    }

    // Statements and expressions

    /// Remember the expected type of a function or literal, for its visit.
    fn expect(&mut self, node: Node<'a>, row: usize) {
        if row == 0 {
            return;
        }
        let mut pending = vec![(node, row)];
        while let Some((node, row)) = pending.pop() {
            match node.kind() {
                "parenthesized_expression" | "non_null_expression" => {
                    pending.extend(node.named_child(0).map(|n| (n, row)));
                }
                "satisfies_expression" | "as_expression" => {
                    if let (Some(value), None) = (node.named_child(0), node.named_child(1)) {
                        pending.push((value, row));
                    }
                }
                "ternary_expression" => {
                    pending.extend(field(node, "consequence").map(|n| (n, row)));
                    pending.extend(field(node, "alternative").map(|n| (n, row)));
                }
                "binary_expression" => {
                    pending.extend(field(node, "right").map(|n| (n, row)));
                    pending.extend(field(node, "left").map(|n| (n, row)));
                }
                "await_expression" => {}
                _ => {
                    self.values.insert(node.id() ^ EXPECTED, row);
                }
            }
        }
    }

    fn expected(&self, node: Node<'_>) -> usize {
        self.values
            .get(&(node.id() ^ EXPECTED))
            .copied()
            .unwrap_or(0)
    }

    fn block(&mut self, node: Node<'a>) {
        self.within(Scope::default(), |this| {
            let list = children(node);
            this.declare(&list, false);
            this.statements(list);
        });
    }

    fn statements(&mut self, list: Vec<Node<'a>>) {
        let mut narrowed = 0;
        for statement in list {
            self.visit(statement);
            // `if (!isA(x)) return;` holds for the rest of the block.
            if statement.kind() == "if_statement" && field(statement, "alternative").is_none() {
                let ends = field(statement, "consequence").is_some_and(leaves);
                if let Some(condition) = field(statement, "condition").filter(|_| ends) {
                    let scope = self.narrow(condition, false);
                    if !scope.is_empty() {
                        self.scopes.push(scope);
                        narrowed += 1;
                    }
                }
            }
        }
        for _ in 0..narrowed {
            self.scopes.pop();
        }
    }

    /// Variables that a condition gives a more exact type if it is `truth`.
    fn narrow(&mut self, condition: Node<'a>, truth: bool) -> Scope<'a> {
        let mut scope = Scope::default();
        let mut pending = vec![(condition, truth)];
        while let Some((node, truth)) = pending.pop() {
            match node.kind() {
                "parenthesized_expression" => {
                    pending.extend(node.named_child(0).map(|n| (n, truth)));
                }
                "unary_expression" => {
                    let not = field(node, "operator").is_some_and(|o| o.kind() == "!");
                    if not {
                        pending.extend(field(node, "argument").map(|n| (n, !truth)));
                    }
                }
                "binary_expression" => {
                    let (Some(left), Some(right), Some(operator)) = (
                        field(node, "left"),
                        field(node, "right"),
                        field(node, "operator"),
                    ) else {
                        continue;
                    };
                    match operator.kind() {
                        "&&" if truth => pending.extend([(right, true), (left, true)]),
                        "||" if !truth => pending.extend([(right, false), (left, false)]),
                        "instanceof" if path(left) => {
                            let class = self.value(right);
                            let own = self.value(left);
                            let row = match class {
                                0 => 0,
                                _ if truth => self.row(json!(["in", class, own])),
                                _ => self.row(json!(["in", class, own, true])),
                            };
                            self.keep(&mut scope, left, row);
                        }
                        "===" | "==" | "!==" | "!=" => {
                            let equal = operator.kind().starts_with('!') != truth;
                            if left.kind() != "member_expression" || right.kind() != "string" {
                                continue;
                            }
                            let (Some(object), Some(name), Some(text)) = (
                                field(left, "object").filter(|n| path(*n)),
                                field(left, "property"),
                                self.literal(right),
                            ) else {
                                continue;
                            };
                            let row = self.value(object);
                            if row != 0 {
                                let name = self.text(name);
                                let row = if equal {
                                    self.row(json!(["ds", row, name, text]))
                                } else {
                                    self.row(json!(["ds", row, name, text, true]))
                                };
                                self.keep(&mut scope, object, row);
                            }
                        }
                        _ => (),
                    }
                }
                "call_expression" => {
                    let Some(list) = field(node, "arguments").filter(|n| n.kind() == "arguments")
                    else {
                        continue;
                    };
                    let list = children(list);
                    if list.len() > 3 || !list.iter().any(|n| path(*n)) {
                        continue;
                    }
                    let call = self.value(node);
                    if call == 0 {
                        continue;
                    }
                    for (at, item) in list.into_iter().enumerate() {
                        if path(item) {
                            let row = self.value(item);
                            let row = if truth {
                                self.row(json!(["gd", call, at, row]))
                            } else {
                                self.row(json!(["gd", call, at, row, true]))
                            };
                            self.keep(&mut scope, item, row);
                        }
                    }
                }
                _ => (),
            }
        }
        scope
    }

    /// Narrow a variable or a member. A name that is no variable is left alone.
    fn keep(&self, scope: &mut Scope<'a>, node: Node<'a>, row: usize) {
        let text = self.text(node);
        if node.kind() != "identifier" {
            scope.paths.insert(text, row);
        } else if self.local(text) {
            scope.names.insert(text, Name::Row(row));
        }
    }

    /// Row of a narrowed member.
    fn narrowed(&self, node: Node<'a>) -> Option<usize> {
        for scope in self.scopes.iter().rev() {
            if !scope.paths.is_empty() {
                if let Some(row) = scope.paths.get(self.text(node)) {
                    return Some(*row);
                }
            }
            if scope.function {
                return None;
            }
        }
        None
    }

    fn local(&self, name: &str) -> bool {
        let found = self.scopes.iter().rev().find_map(|s| s.names.get(name));
        matches!(found, Some(Name::Local(_) | Name::Row(_)))
    }

    fn visit_all(&mut self, node: Node<'a>) {
        for child in children(node) {
            self.visit(child);
        }
    }

    fn visit(&mut self, node: Node<'a>) {
        if self.depth > MAX_DEPTH || self.rows.len() > MAX_ROWS || node.named_child_count() == 0 {
            return;
        }
        self.depth += 1;
        self.visit_inner(node);
        self.depth -= 1;
    }

    fn visit_inner(&mut self, node: Node<'a>) {
        match node.kind() {
            "import_statement" | "comment" | "string" => (),
            "statement_block" => self.block(node),
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                let Some(name) = field(node, "name") else {
                    return;
                };
                let name = self.text(name);
                let key = self.key(node, name);
                let row = if node.kind() == "function_signature" {
                    self.signature(node, "f", "return_type")
                } else {
                    self.function(node, 0, None)
                };
                let body = field(node, "body").is_some();
                self.decls.insert(key, json!(["f", row, body]));
            }
            "arrow_function" | "function_expression" | "function" | "generator_function" => {
                self.value(node);
            }
            "class_declaration" | "abstract_class_declaration" => {
                self.class(node);
            }
            "class" => {
                self.value(node);
            }
            "interface_declaration" => {
                if let Some(name) = field(node, "name") {
                    let name = self.text(name);
                    self.interface(node, name);
                }
            }
            "type_alias_declaration" => {
                let (Some(name), Some(value)) = (field(node, "name"), field(node, "value")) else {
                    return;
                };
                let key = self.key(node, self.text(name));
                self.within(Scope::default(), |this| {
                    let generics = this.generics(node);
                    let row = this.ty(value);
                    this.decls.insert(key, json!(["t", generics, row]));
                });
            }
            "enum_declaration" => {
                if let Some(name) = field(node, "name") {
                    let key = self.key(node, self.text(name));
                    self.decls.insert(key, json!(["e"]));
                }
                if let Some(body) = field(node, "body") {
                    self.visit_all(body);
                }
            }
            "internal_module" | "module" => {
                let (Some(name), Some(body)) = (field(node, "name"), field(node, "body")) else {
                    return;
                };
                let name = match name.kind() {
                    "string" => self.literal(name).unwrap_or(""),
                    _ => self.text(name),
                };
                let key = self.key(node, name);
                self.tops.push(HashMap::new());
                let mut inner = Scope::default();
                let list = children(body);
                self.scopes.push(std::mem::take(&mut inner));
                self.declare(&list, true);
                // Names of a namespace are found by their key.
                let own = self.tops.last().expect("pushed above").clone();
                for (name, keys) in own {
                    let last = keys.last().cloned().unwrap_or_default();
                    if !matches!(self.scope().names.get(name), Some(Name::Local(_)) | None) {
                        self.scope().names.insert(name, Name::Nested(last.clone()));
                    }
                    self.scope().types.insert(name, last);
                }
                self.statements(list);
                self.scopes.pop();
                let tops = self.tops.pop().unwrap_or_default();
                let names: Map = tops
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .map(|(name, keys)| (name, Value::from(keys)))
                    .collect();
                self.decls.insert(key, json!(["s", names]));
            }
            "variable_declarator" => {
                let Some(pattern) = field(node, "name") else {
                    return;
                };
                if field(node, "value").is_none() && field(node, "type").is_none() {
                    return;
                }
                let row = self.initial(node);
                self.assign(pattern, row);
                if field(node, "type").is_some() {
                    self.fix(pattern);
                }
            }
            "assignment_expression" => {
                let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else {
                    return;
                };
                if left.kind() == "member_expression" {
                    let row = self.value(left);
                    self.expect(right, row);
                    self.visit(left);
                } else if left.kind() == "identifier" {
                    let name = self.text(left);
                    let found = self.scopes.iter().rev().find_map(|s| s.names.get(name));
                    if let Some(Name::Local(number)) = found {
                        if self.typed.contains(number) {
                            let row = json!(["l", *number]);
                            let row = self.row(row);
                            self.expect(right, row);
                        }
                    }
                }
                self.visit(right);
                if left.kind() != "member_expression" {
                    let row = self.value(right);
                    self.write(left, row);
                }
            }
            "augmented_assignment_expression" => {
                if let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) {
                    self.visit(right);
                    self.visit(left);
                    let row = self.value(right);
                    let logical = field(node, "operator")
                        .is_some_and(|o| matches!(o.kind(), "??=" | "||=" | "&&="));
                    self.write(left, if logical { row } else { 0 });
                }
            }
            "for_in_statement" => {
                self.within(Scope::default(), |this| {
                    let (Some(left), Some(right)) = (field(node, "left"), field(node, "right"))
                    else {
                        return;
                    };
                    this.visit(right);
                    let of = field(node, "operator").is_some_and(|o| o.kind() == "of");
                    let row = if of {
                        let list = this.value(right);
                        let row = this.step("it", list);
                        if has(node, "await") {
                            this.step("w", row)
                        } else {
                            row
                        }
                    } else {
                        this.primitive("string")
                    };
                    if field(node, "kind").is_some() {
                        this.bind(left, false);
                        this.assign(left, row);
                    } else {
                        this.write(left, row);
                    }
                    if let Some(body) = field(node, "body") {
                        this.visit(body);
                    }
                });
            }
            "for_statement" => {
                self.within(Scope::default(), |this| {
                    if let Some(first) = field(node, "initializer") {
                        this.declare(&[first], false);
                    }
                    this.visit_all(node);
                });
            }
            "catch_clause" => {
                self.within(Scope::default(), |this| {
                    if let Some(parameter) = field(node, "parameter") {
                        this.bind(parameter, false);
                        this.assign(parameter, 0);
                    }
                    if let Some(body) = field(node, "body") {
                        this.visit(body);
                    }
                });
            }
            "if_statement" | "ternary_expression" | "while_statement" => {
                let Some(condition) = field(node, "condition") else {
                    return;
                };
                self.visit(condition);
                let yes = field(node, "consequence").or_else(|| field(node, "body"));
                for (branch, truth) in [(yes, true), (field(node, "alternative"), false)] {
                    if let Some(branch) = branch {
                        let scope = self.narrow(condition, truth);
                        self.within(scope, |this| this.visit(branch));
                    }
                }
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else {
                    return;
                };
                self.visit(left);
                let truth = match field(node, "operator").map(|o| o.kind()) {
                    Some("&&") => true,
                    Some("||") => false,
                    _ => return self.visit(right),
                };
                let scope = self.narrow(left, truth);
                self.within(scope, |this| this.visit(right));
            }
            "switch_statement" => self.switch(node),
            "return_statement" => {
                let value = node.named_child(0).filter(|n| n.kind() != "comment");
                let expected = self.returns.last().map_or(0, |r| r.expected);
                let row = match value {
                    Some(value) => {
                        self.expect(value, expected);
                        self.visit(value);
                        self.value(value)
                    }
                    None => self.primitive("undefined"),
                };
                if let Some(returns) = self.returns.last_mut() {
                    returns.rows.push(row);
                }
            }
            "yield_expression" => {
                if let Some(returns) = self.returns.last_mut() {
                    returns.yields = true;
                }
                self.visit_all(node);
            }
            "call_expression" | "new_expression" => {
                self.call(node);
            }
            "member_expression" => {
                self.read(node);
            }
            "object" | "array" => self.literal_parts(node),
            "jsx_opening_element" | "jsx_self_closing_element" => self.element(node),
            "type_annotation" | "type_arguments" | "type_parameters" => (),
            "satisfies_expression" | "as_expression" => {
                if let Some(value) = node.named_child(0) {
                    if let Some(ty) = node.named_child(1) {
                        let ty = self.ty(ty);
                        self.expect(value, ty);
                    }
                    self.visit(value);
                }
            }
            "export_statement" => {
                let spec = field(node, "source").and_then(|n| self.literal(n));
                for child in children(node) {
                    if child.kind() == "export_clause" {
                        for item in children(child) {
                            let name = field(item, "name").map_or("", |n| self.text(n));
                            if let Some(spec) = spec.filter(|_| name == "default") {
                                let alias = field(item, "alias").map_or(name, |n| self.text(n));
                                let end = child.end_position().row + 1;
                                self.defaults.push(json!({"name":name,"alias":alias,"module":spec,"line":line(child),"end":end}));
                                let (line, column) = self.place(item);
                                let row = self.row(json!(["xp", name, spec]));
                                self.sites.push((
                                    line,
                                    column,
                                    alias.to_owned(),
                                    "references",
                                    row,
                                ));
                                continue;
                            }
                            if let Some(name) =
                                field(item, "name").filter(|n| n.kind() == "identifier")
                            {
                                let (line, column) = self.place(name);
                                let name = self.text(name);
                                let row = self.row(json!(["xp", name, spec]));
                                self.sites
                                    .push((line, column, name.to_owned(), "references", row));
                            }
                        }
                    }
                    if child.kind() == "namespace_export" {
                        if let (Some(name), Some(spec)) = (child.named_child(0), spec) {
                            let name = self.text(name);
                            self.spaces.insert(name.to_owned(), spec.into());
                            let key = self.key(node, name);
                            self.tops[0].entry(name).or_default().push(key.clone());
                            self.decls.insert(key, json!(["im", spec]));
                        }
                        continue;
                    }
                    if !matches!(child.kind(), "export_clause" | "string") {
                        self.visit(child);
                    }
                }
                if let Some(value) = field(node, "value") {
                    let row = self.value(value);
                    let key = self.key(node, "default");
                    self.tops[0].entry("default").or_default().push(key.clone());
                    self.vars.push(vec![row]);
                    let number = self.vars.len() - 1;
                    self.decls.insert(key, json!(["v", number]));
                }
            }
            _ => self.visit_all(node),
        }
    }

    fn switch(&mut self, node: Node<'a>) {
        let (Some(value), Some(body)) = (field(node, "value"), field(node, "body")) else {
            return;
        };
        self.visit(value);
        let mut inner = value;
        while inner.kind() == "parenthesized_expression" {
            match inner.named_child(0) {
                Some(next) => inner = next,
                None => return,
            }
        }
        let subject = (inner.kind() == "member_expression")
            .then(|| Some((field(inner, "object")?, field(inner, "property")?)))
            .flatten()
            .filter(|(object, _)| object.kind() == "identifier");
        self.within(Scope::default(), |this| {
            let cases = children(body);
            let each: Vec<_> = cases
                .iter()
                .map(|case| {
                    let value = field(*case, "value");
                    let list = children(*case);
                    let skip = usize::from(value.is_some());
                    (value, list.into_iter().skip(skip).collect::<Vec<_>>())
                })
                .collect();
            for (_, list) in &each {
                this.declare(list, false);
            }
            let mut open = false;
            for (value, list) in each {
                let text = value.and_then(|v| this.literal(v));
                let mut scope = Scope::default();
                // Without a break the case before runs on into this one.
                if let (Some((object, name)), Some(text), false) = (subject, text, open) {
                    let row = this.value(object);
                    let own = this.text(object);
                    if row != 0 && this.local(own) {
                        let name = this.text(name);
                        let row = this.row(json!(["ds", row, name, text]));
                        scope.names.insert(own, Name::Row(row));
                    }
                }
                open = !list.last().is_some_and(|n| leaves(*n));
                this.within(scope, |this| this.statements(list));
            }
        });
    }

    fn write(&mut self, left: Node<'a>, row: usize) {
        if left.kind() == "identifier" {
            let name = self.text(left);
            let found = self.scopes.iter().rev().find_map(|s| s.names.get(name));
            if let Some(Name::Local(number)) = found {
                if self.typed.contains(number) {
                    return;
                }
            }
        }
        match left.kind() {
            "identifier" | "object_pattern" | "array_pattern" => self.assign(left, row),
            _ => self.visit(left),
        }
    }

    /// `<Component on={...}>`
    fn element(&mut self, node: Node<'a>) {
        let name = field(node, "name");
        let component = name.filter(|n| {
            n.kind() == "member_expression"
                || !self.text(*n).starts_with(|c: char| c.is_ascii_lowercase())
        });
        let component = component.map_or(0, |n| self.value(n));
        let props = self.step("jx", component);
        for item in children(node) {
            if item.kind() != "jsx_attribute" {
                if item.kind() == "jsx_expression" {
                    self.visit(item);
                }
                continue;
            }
            let (Some(key), Some(value)) = (item.named_child(0), item.named_child(1)) else {
                continue;
            };
            if value.kind() == "jsx_expression" {
                if let Some(inner) = value.named_child(0) {
                    let row = self.expected_member(props, self.text(key));
                    self.expect(inner, row);
                }
            }
            self.visit(value);
        }
    }

    fn expected_member(&mut self, row: usize, name: &str) -> usize {
        match row {
            0 => 0,
            _ => self.row(json!(["cm", row, name])),
        }
    }

    fn literal_parts(&mut self, node: Node<'a>) {
        let expected = self.expected(node);
        let list = node.kind() == "array";
        for (at, item) in children(node).into_iter().enumerate() {
            match item.kind() {
                "pair" => {
                    let (Some(key), Some(value)) = (field(item, "key"), field(item, "value"))
                    else {
                        continue;
                    };
                    let name = match key.kind() {
                        "string" => self.literal(key),
                        "property_identifier" => Some(self.text(key)),
                        _ => {
                            self.visit(key);
                            None
                        }
                    };
                    let row = self.expected_member(expected, name.unwrap_or("[]"));
                    self.expect(value, row);
                    self.visit(value);
                }
                // `value` visits its body.
                "method_definition" => {}
                _ if list && expected != 0 => {
                    let row = self.row(json!(["ce", expected, at]));
                    self.expect(item, row);
                    self.visit(item);
                }
                _ => self.visit(item),
            }
        }
        self.value(node);
    }

    fn place(&self, mut node: Node<'_>) -> (u64, u64) {
        // The parser reads `a && b!.c` as `(a && b)!.c`.
        let mut at = node;
        while let Some(inner) = match at.kind() {
            "member_expression" | "subscript_expression" => field(at, "object"),
            "call_expression" => field(at, "function"),
            "non_null_expression" => at.named_child(0),
            "binary_expression" => field(at, "right"),
            _ => None,
        } {
            if at.kind() == "binary_expression" {
                node = inner;
            }
            at = inner;
        }
        let start = node.start_position();
        let from = self.lines[start.row];
        let column = self.source[from..node.start_byte()].encode_utf16().count();
        (start.row as u64 + 1, column as u64)
    }

    /// Whether the first name of a chain is known in this file.
    fn rooted(&self, mut node: Node<'a>) -> bool {
        loop {
            let inner = match node.kind() {
                "member_expression" | "subscript_expression" => field(node, "object"),
                "call_expression" => field(node, "function"),
                "new_expression" => field(node, "constructor"),
                "this" | "super" => return true,
                "identifier" => {
                    let name = self.text(node);
                    return self.script || self.scopes.iter().any(|s| s.names.contains_key(name));
                }
                "string" | "template_string" | "array" | "object" | "regex" | "number" => {
                    return node.kind() == "array" || node.kind() == "object"
                }
                _ => node.named_child(0),
            };
            match inner {
                Some(inner) => node = inner,
                None => return false,
            }
        }
    }

    fn site(&mut self, at: Node<'a>, function: Node<'a>, kind: &'static str, row: usize) {
        if row == 0 {
            return;
        }
        let Some(property) = field(function, "property") else {
            return;
        };
        if !matches!(
            property.kind(),
            "property_identifier" | "private_property_identifier"
        ) || !self.rooted(function)
        {
            return;
        }
        let (line, column) = self.place(at);
        let name = self.text(property).to_owned();
        if name == "constructor" {
            return;
        }
        self.sites.push((line, column, name, kind, row));
    }

    fn read(&mut self, node: Node<'a>) {
        if let Some(object) = field(node, "object") {
            self.visit(object);
        }
        let object = field(node, "object").map_or(0, |o| self.value(o));
        let name = field(node, "property").map_or("", |p| self.text(p));
        let row = self.member(object, name);
        self.site(node, node, "references", row);
    }

    fn call(&mut self, node: Node<'a>) -> usize {
        if let Some(row) = self.values.get(&node.id()) {
            return *row;
        }
        let new = node.kind() == "new_expression";
        let callee = field(node, if new { "constructor" } else { "function" });
        let Some(mut callee) = callee else {
            return 0;
        };
        while matches!(
            callee.kind(),
            "parenthesized_expression" | "non_null_expression"
        ) {
            match callee.named_child(0) {
                Some(inner) => callee = inner,
                None => return 0,
            }
        }
        let list = field(node, "arguments").filter(|n| n.kind() == "arguments");
        let list = list.map_or(Vec::new(), children);
        if callee.kind() == "import" || self.text(callee) == "require" && !self.known(callee) {
            for item in &list {
                self.visit(*item);
            }
            let spec = list.first().and_then(|n| self.literal(*n));
            let mut row = spec.map_or(0, |spec| self.row(json!(["im", spec])));
            if callee.kind() == "import" {
                row = self.step("pr", row);
            }
            self.values.insert(node.id(), row);
            return row;
        }
        // The function is visited before the arguments, as in the source.
        if callee.kind() == "member_expression" {
            if let Some(object) = field(callee, "object") {
                self.visit(object);
            }
        } else {
            self.visit(callee);
        }
        let function = self.value(callee);
        // The arguments refer to the call that expects them.
        let own = self.fresh(json!(["x"]));
        self.values
            .insert(node.id(), if function == 0 { 0 } else { own });
        let mut args = Vec::new();
        for (at, item) in list.into_iter().enumerate() {
            if function != 0
                && matches!(
                    item.kind(),
                    "arrow_function"
                        | "function_expression"
                        | "object"
                        | "array"
                        | "parenthesized_expression"
                        | "ternary_expression"
                        | "binary_expression"
                )
            {
                let row = self.fresh(json!(["ar", own, at]));
                self.expect(item, row);
            }
            self.visit(item);
            if item.kind() == "spread_element" {
                let list = item.named_child(0).map_or(0, |n| self.value(n));
                args.push(json!([list]));
            } else {
                args.push(self.value(item).into());
            }
        }
        if let Some(list) = field(node, "arguments").filter(|n| n.kind() != "arguments") {
            self.visit(list);
            // A template that a function reads.
            args.push(json!([0]));
        }
        let types = self.type_arguments(node);
        if function == 0 {
            return 0;
        }
        self.rows[own] = json!([if new { "nw" } else { "()" }, function, args, types]);
        if callee.kind() == "member_expression" {
            let kind = if new { "instantiates" } else { "calls" };
            self.site(node, callee, kind, own);
        }
        own
    }

    fn known(&self, name: Node<'_>) -> bool {
        let name = self.text(name);
        self.scopes.iter().any(|s| s.names.contains_key(name))
    }

    fn this(&mut self, tag: &str) -> usize {
        let found = self.scopes.iter().rev().find_map(|s| s.this.clone());
        match found.flatten() {
            Some((key, fixed)) => self.row(json!([tag, key, fixed])),
            None => 0,
        }
    }

    /// Row of the type of an expression.
    fn value(&mut self, node: Node<'a>) -> usize {
        if self.depth > MAX_DEPTH {
            return 0;
        }
        self.depth += 1;
        let row = self.value_inner(node).unwrap_or(0);
        self.depth -= 1;
        row
    }

    fn value_inner(&mut self, node: Node<'a>) -> Option<usize> {
        Some(match node.kind() {
            "identifier" | "shorthand_property_identifier" | "undefined" => {
                let name = self.text(node);
                if name == "undefined" {
                    return Some(self.primitive(name));
                }
                let found = self.scopes.iter().rev().find_map(|s| s.names.get(name));
                match found.cloned() {
                    Some(Name::Local(number)) => self.row(json!(["l", number])),
                    Some(Name::Nested(key)) => self.row(json!(["d", key])),
                    Some(Name::NestedType) => 0,
                    Some(Name::Row(row)) => row,
                    Some(Name::Top) | None => self.row(json!(["v", name])),
                }
            }
            "this" => self.this("th"),
            "super" => self.this("su"),
            "null" => self.primitive("null"),
            "true" | "false" => self.primitive("boolean"),
            "number" => self.primitive("number"),
            "string" => self.string(node),
            "template_string" => self.primitive("string"),
            "regex" => self.row(json!(["n", "RegExp", []])),
            "parenthesized_expression" | "non_null_expression" => {
                let inner = node.named_child(0)?;
                self.value(inner)
            }
            "satisfies_expression" => self.value(node.named_child(0)?),
            "as_expression" => match node.named_child(1) {
                Some(ty) => self.ty(ty),
                None => self.value(node.named_child(0)?),
            },
            "type_assertion" => {
                let ty = node.named_child(0)?.named_child(0)?;
                self.ty(ty)
            }
            "instantiation_expression" => self.value(node.named_child(0)?),
            "member_expression" => {
                if let Some(row) = self.narrowed(node) {
                    return Some(row);
                }
                let object = self.value(field(node, "object")?);
                let name = self.text(field(node, "property")?);
                self.member(object, name)
            }
            "nested_identifier" => {
                let object = self.value(field(node, "object")?);
                let name = self.text(field(node, "property")?);
                self.member(object, name)
            }
            "subscript_expression" => {
                let object = self.value(field(node, "object")?);
                let index = self.value(field(node, "index")?);
                if object == 0 {
                    return None;
                }
                self.row(json!(["e", object, index]))
            }
            "call_expression" | "new_expression" => self.call(node),
            "await_expression" => {
                let of = self.value(children(node).pop()?);
                self.step("w", of)
            }
            "ternary_expression" => {
                let condition = field(node, "condition")?;
                let mut rows = Vec::new();
                for (name, truth) in [("consequence", true), ("alternative", false)] {
                    let branch = field(node, name)?;
                    let scope = self.narrow(condition, truth);
                    rows.push(self.within(scope, |this| this.value(branch)));
                }
                self.any(rows)
            }
            "binary_expression" => {
                let left = field(node, "left")?;
                let right = field(node, "right")?;
                match field(node, "operator")?.kind() {
                    "&&" => {
                        let scope = self.narrow(left, true);
                        self.within(scope, |this| this.value(right))
                    }
                    "||" | "??" => {
                        let rows = vec![self.value(left), self.value(right)];
                        self.any(rows)
                    }
                    "==" | "===" | "!=" | "!==" | "<" | ">" | "<=" | ">=" | "in" | "instanceof" => {
                        self.primitive("boolean")
                    }
                    "+" => return None,
                    _ => self.primitive("number"),
                }
            }
            "unary_expression" => match field(node, "operator")?.kind() {
                "!" | "delete" => self.primitive("boolean"),
                "typeof" => self.primitive("string"),
                "void" => self.primitive("undefined"),
                _ => self.primitive("number"),
            },
            "assignment_expression" => self.value(field(node, "right")?),
            "sequence_expression" => self.value(children(node).pop()?),
            kind if is_function(node) || kind == "class" => {
                if let Some(row) = self.values.get(&node.id()) {
                    return Some(*row);
                }
                let expected = self.expected(node);
                let row = if kind == "class" {
                    let key = self.class(node);
                    self.row(json!(["d", key]))
                } else {
                    self.function(node, expected, None)
                };
                self.values.insert(node.id(), row);
                row
            }
            "array" => {
                if let Some(row) = self.values.get(&node.id()) {
                    return Some(*row);
                }
                let mut items = Vec::new();
                for item in children(node).into_iter().take(64) {
                    let row = if item.kind() == "spread_element" {
                        let list = self.value(item.named_child(0)?);
                        self.step("it", list)
                    } else {
                        self.value(item)
                    };
                    if !items.contains(&row) || items.len() < 8 {
                        items.push(row);
                    }
                }
                let row = self.row(json!(["al", items]));
                self.values.insert(node.id(), row);
                row
            }
            "object" => {
                if let Some(row) = self.values.get(&node.id()) {
                    return Some(*row);
                }
                let expected = self.expected(node);
                let mut members = Vec::new();
                let mut spreads = Vec::new();
                for item in children(node) {
                    match item.kind() {
                        "pair" => {
                            let key = field(item, "key")?;
                            let value = field(item, "value")?;
                            let row = self.value(value);
                            let name = match key.kind() {
                                "string" => self.literal(key),
                                "property_identifier" => Some(self.text(key)),
                                _ => None,
                            };
                            if let Some(name) = name {
                                members.push((name.to_owned(), row, 0, line(item)));
                            }
                        }
                        "shorthand_property_identifier" => {
                            let row = self.value(item);
                            members.push((self.text(item).to_owned(), row, 0, line(item)));
                        }
                        "method_definition" => {
                            let key = field(item, "name")?;
                            let name = self.text(key);
                            let row = self.expected_member(expected, name);
                            let row = self.function(item, row, None);
                            let mut flags = METHOD;
                            if has(item, "get") || has(item, "set") {
                                flags |= ACCESSOR;
                            }
                            members.push((name.to_owned(), row, flags, line(item)));
                        }
                        "spread_element" => {
                            let of = item.named_child(0)?;
                            spreads.push(self.value(of));
                        }
                        _ => (),
                    }
                }
                let members = self.listed(members);
                let row = self.row(json!(["o", members, spreads, 1]));
                self.values.insert(node.id(), row);
                row
            }
            _ => return None,
        })
    }
}

/// Node ids are addresses, so their lowest bit is free.
const EXPECTED: usize = 1;

pub struct Facts {
    pub facts: Value,
    /// Modules by the name of `export * as name from 'module'`.
    pub spaces: Map,
    /// `export { default as name } from 'module'` as in `forward`.
    pub defaults: Vec<Value>,
    pub sites: Vec<Site>,
}

/// Row numbers in a row.
pub(super) fn links(
    row: &Value,
    out: &mut Vec<usize>,
    change: Option<&HashMap<usize, usize>>,
) -> Value {
    let list = match row.as_array() {
        Some(list) => list,
        None => return row.clone(),
    };
    let mut row = list.to_vec();
    let mut at = |value: &mut Value| {
        if let Some(n) = value.as_u64() {
            out.push(n as usize);
            if let Some(change) = change {
                *value = change.get(&(n as usize)).copied().unwrap_or(0).into();
            }
        }
    };
    fn each(value: &mut Value, at: &mut impl FnMut(&mut Value)) {
        value.as_array_mut().into_iter().flatten().for_each(at);
    }
    let tag = list[0].as_str().unwrap_or("").to_owned();
    match tag.as_str() {
        "n" => each(&mut row[2], &mut at),
        "g" => at(&mut row[2]),
        "q" => {
            at(&mut row[1]);
            each(&mut row[3], &mut at);
        }
        "|" | "&" | "al" => each(&mut row[1], &mut at),
        "u" => each(&mut row[1], &mut |item| at(&mut item[0])),
        "f" | "nf" => {
            generic_links(&mut row[1], &mut at);
            each(&mut row[2], &mut |item| at(&mut item[1]));
            at(&mut row[3]);
        }
        "o" => {
            each(&mut row[1], &mut |item| at(&mut item[1]));
            each(&mut row[2], &mut at);
        }
        "is" => at(&mut row[2]),
        "ix" | "e" | "in" => {
            at(&mut row[1]);
            at(&mut row[2]);
        }
        "()" | "nw" => {
            at(&mut row[1]);
            each(&mut row[2], &mut |item| {
                if item.is_array() {
                    at(&mut item[0]);
                } else {
                    at(item);
                }
            });
            each(&mut row[3], &mut at);
        }
        "gd" => {
            at(&mut row[1]);
            at(&mut row[3]);
        }
        "a" | "tq" | "ko" | "m" | "it" | "w" | "pr" | "ds" | "ar" | "jx" | "cm" | "ce" | "cr"
        | "cp" | "cs" => at(&mut row[1]),
        _ => (),
    }
    row.into()
}

fn generic_links(list: &mut Value, at: &mut impl FnMut(&mut Value)) {
    for item in list.as_array_mut().into_iter().flatten() {
        at(&mut item[1]);
        at(&mut item[2]);
    }
}

pub(super) fn decl_links(
    decl: &Value,
    out: &mut Vec<usize>,
    change: Option<&HashMap<usize, usize>>,
) -> Value {
    let mut decl = decl.clone();
    let mut at = |value: &mut Value| {
        if let Some(n) = value.as_u64() {
            out.push(n as usize);
            if let Some(change) = change {
                *value = change.get(&(n as usize)).copied().unwrap_or(0).into();
            }
        }
    };
    let mut each = |value: &mut Value, part: Option<usize>| {
        for item in value.as_array_mut().into_iter().flatten() {
            match part {
                Some(part) => at(&mut item[part]),
                None => at(item),
            }
        }
    };
    let tag = decl[0].as_str().unwrap_or("").to_owned();
    match tag.as_str() {
        "c" => {
            each(&mut decl[1], Some(1));
            each(&mut decl[1], Some(2));
            each(&mut decl[3], None);
            each(&mut decl[4], None);
            each(&mut decl[5], Some(1));
            let mut parent = json!([decl[2].clone()]);
            each(&mut parent, None);
            decl[2] = parent[0].clone();
        }
        "i" => {
            each(&mut decl[1], Some(1));
            each(&mut decl[1], Some(2));
            each(&mut decl[2], None);
            each(&mut decl[3], Some(1));
        }
        "t" => {
            each(&mut decl[1], Some(1));
            each(&mut decl[1], Some(2));
            at(&mut decl[2]);
        }
        "f" => at(&mut decl[1]),
        _ => (),
    }
    decl
}

impl Reader<'_> {
    /// Keep what the sites and the names of the file can reach.
    fn finish(mut self, keep: &dyn Fn(&Site) -> bool) -> Facts {
        self.sites.retain(|site| keep(site));
        let tops = self.tops.pop().unwrap_or_default();
        let vars: Vec<usize> = std::mem::take(&mut self.vars)
            .into_iter()
            .map(|rows| if rows.is_empty() { 0 } else { self.any(rows) })
            .collect();
        let mut rows: Vec<bool> = vec![false; self.rows.len()];
        let mut decls: HashSet<String> = HashSet::new();
        let mut used: HashSet<usize> = HashSet::new();
        let mut pending: Vec<usize> = self.sites.iter().map(|s| s.4).collect();
        let mut names: Vec<String> = tops.values().flatten().cloned().collect();
        rows[0] = true;
        loop {
            if let Some(at) = pending.pop() {
                if std::mem::replace(&mut rows[at], true) {
                    continue;
                }
                let row = &self.rows[at];
                links(row, &mut pending, None);
                match row[0].as_str() {
                    Some("l") => {
                        let number = row[1].as_u64().unwrap_or(0) as usize;
                        if used.insert(number) {
                            pending.push(vars[number]);
                        }
                    }
                    Some("d" | "th" | "su" | "n") => {
                        names.extend(
                            row[1]
                                .as_str()
                                .filter(|n| n.contains('@'))
                                .map(str::to_owned),
                        );
                    }
                    _ => (),
                }
            } else if let Some(name) = names.pop() {
                let Some(decl) = self.decls.get(&name) else {
                    continue;
                };
                if !decls.insert(name) {
                    continue;
                }
                match decl[0].as_str() {
                    Some("v") => {
                        let number = decl[1].as_u64().unwrap_or(0) as usize;
                        if used.insert(number) {
                            pending.push(vars[number]);
                        }
                    }
                    Some("s") => names.extend(
                        decl[1]
                            .as_object()
                            .into_iter()
                            .flat_map(|m| m.values())
                            .filter_map(Value::as_array)
                            .flatten()
                            .filter_map(|v| Some(v.as_str()?.to_owned())),
                    ),
                    _ => {
                        decl_links(decl, &mut pending, None);
                    }
                }
            } else {
                break;
            }
        }
        // A row is found by the place of its size, which comes before its cells.
        let mut change = HashMap::new();
        let kept: Vec<usize> = (0..rows.len()).filter(|i| rows[*i]).collect();
        let mut size = 0;
        for old in &kept {
            change.insert(*old, size);
            size += 1 + self.rows[*old].as_array().map_or(0, <[Value]>::len);
        }
        let mut sink = Vec::new();
        // A local variable is only another name for the row of its value.
        let new_vars: HashMap<usize, usize> =
            used.iter().map(|v| (*v, change[&vars[*v]])).collect();
        let mut cells: Vec<Value> = Vec::with_capacity(size);
        for at in &kept {
            let mut row = &self.rows[*at];
            let changed;
            if row[0] == "l" {
                let number = row[1].as_u64().unwrap_or(0) as usize;
                changed = json!(["l", new_vars[&number]]);
                row = &changed;
            } else {
                changed = links(row, &mut sink, Some(&change));
                row = &changed;
            }
            let row = row.as_array().unwrap_or_default();
            cells.push(row.len().into());
            cells.extend(row.iter().cloned());
        }
        let mut out = Map::new();
        for name in decls {
            let decl = &self.decls.get(&name).expect("collected above");
            let decl = if decl[0] == "v" {
                let number = decl[1].as_u64().unwrap_or(0) as usize;
                json!(["v", new_vars[&number]])
            } else {
                decl_links(decl, &mut sink, Some(&change))
            };
            out.insert(name, decl);
        }
        let names: Map = tops
            .into_iter()
            .map(|(name, keys)| (name, Value::from(keys)))
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .collect();
        for site in &mut self.sites {
            site.4 = change[&site.4];
        }
        Facts {
            spaces: self.spaces,
            defaults: self.defaults,
            facts: json!({"cells": cells, "decls": out, "top": names}),
            sites: self.sites,
        }
    }
}

/// The parser does not end a call signature at the end of its line. Put a `;` in the
/// indentation before each one that follows another member of an interface or object type.
fn separated(source: &str) -> Option<String> {
    let bytes = source.as_bytes();
    let mut open: Vec<bool> = Vec::new();
    let mut found = Vec::new();
    // Start of the current statement and the last byte that is no space or comment.
    let (mut at, mut start, mut last, mut fresh) = (0, 0, 0, true);
    while at < bytes.len() {
        let rest = &bytes[at..];
        let skip = |end: &[u8]| {
            let tail = rest[2.min(rest.len())..].windows(end.len());
            tail.take_while(|w| *w != end).count() + 2
        };
        match bytes[at] {
            b'\n' => fresh = true,
            b' ' | b'\t' | b'\r' => {}
            b'/' if rest.starts_with(b"//") => {
                at += skip(b"\n");
                continue;
            }
            b'/' if rest.starts_with(b"/*") => {
                at += skip(b"*/") + 2;
                continue;
            }
            quote @ (b'\'' | b'"' | b'`') => {
                at += 1;
                while at < bytes.len()
                    && bytes[at] != quote
                    && (quote == b'`' || bytes[at] != b'\n')
                {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                last = at.min(bytes.len() - 1);
                fresh = false;
            }
            byte => {
                let member = matches!(byte, b'<' | b'(') && fresh && open.last() == Some(&true);
                let before = bytes[last];
                let ended = before.is_ascii_alphanumeric()
                    || matches!(before, b'_' | b'$' | b')' | b']' | b'}' | b'\'' | b'"')
                    || before == b'>' && last > 0 && bytes[last - 1] != b'=';
                if member && ended && at > 0 && matches!(bytes[at - 1], b' ' | b'\t') {
                    found.push(at - 1);
                }
                match byte {
                    b'{' => {
                        let head = source.get(start..at).unwrap_or("").trim();
                        let line = head.lines().rev().map(str::trim_start).find(|l| {
                            ["export ", "interface ", "type ", "declare "]
                                .iter()
                                .any(|w| l.starts_with(w))
                        });
                        let mut words = line.unwrap_or("").split_whitespace().take(4);
                        let types =
                            words.any(|w| w == "interface" || w == "type" && head.ends_with('='));
                        open.push(types);
                        start = at + 1;
                    }
                    b'(' | b'[' => open.push(false),
                    b')' | b']' => {
                        open.pop();
                    }
                    b'}' => {
                        open.pop();
                        start = at + 1;
                    }
                    b';' => start = at + 1,
                    _ => {}
                }
                last = at;
                fresh = false;
            }
        }
        at += 1;
    }
    if found.is_empty() {
        return None;
    }
    let mut bytes = source.as_bytes().to_vec();
    found.into_iter().for_each(|at| bytes[at] = b';');
    String::from_utf8(bytes).ok()
}

/// Read a file. `keep` says which sites need a row.
pub fn read(language: &str, source: &str, keep: &dyn Fn(&Site) -> bool) -> Option<Facts> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&crate::walkers::grammar_for(language)?)
        .ok()?;
    let mut tree = parser.parse(source, None)?;
    if tree.root_node().has_error() {
        if let Some(separated) = separated(source) {
            tree = parser.parse(&separated, None)?;
        }
    }
    let lines = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let mut reader = Reader {
        source,
        lines,
        rows: vec![json!(["x"])],
        known: HashMap::new(),
        vars: Vec::new(),
        typed: HashSet::new(),
        scopes: vec![Scope::default()],
        returns: Vec::new(),
        decls: Map::new(),
        tops: vec![HashMap::new()],
        values: HashMap::new(),
        sites: Vec::new(),
        spaces: Map::new(),
        defaults: Vec::new(),
        depth: 0,
        script: false,
        vars_used: source.contains("var "),
    };
    let list = children(tree.root_node());
    reader.declare(&list, true);
    if reader.vars_used {
        reader.hoist(tree.root_node());
    }
    reader.statements(list);
    Some(reader.finish(keep))
}
