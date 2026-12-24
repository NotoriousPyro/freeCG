// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Symbolic callees for call sites. A shape names declarations, types and
//! member steps as they appear in this file and never states a target. The
//! resolver evaluates it against the current snapshot.
//!
//! A shape is a JSON array:
//!   ["t",type]  value of a written type      ["v",name]  file-level name
//!   ["f",name,line] declaration at a line    ["i",name,line] instance of a class
//!   ["c",name,line] a class itself           ["s",shape] parent class of an instance
//!   ["m",shape,name] member                  ["()",shape] call result
//!   ["n",shape] new instance                 ["w",shape] awaited value
//!   ["p",shape] promise                      ["e",shape] element
//!   ["im",module] promise of a module        ["o",{name:shape}] object literal
//!   ["q",module,name] type behind a module or namespace
//!   ["y",name]  file-level type              ["im",module] also an imported module
//!   ["|",shape,...] alternatives that must agree
//!   []          known to be bound or reached through a value of unknown type
use super::{
    evidence::{concrete, generic, Write},
    lookup, Scope,
};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

pub(super) const UNKNOWN: &str = "[]";
const MAX_SHAPE: usize = 2000;
const MAX_STEPS: usize = 24;

/// How a name is declared. Two declarations in one scope are `Other`.
#[derive(Clone)]
pub(super) enum Decl<'a> {
    Function(Node<'a>),
    Class(Node<'a>),
    /// Declarator or parameter with the property path to the name.
    Value(Node<'a>, Vec<&'a str>),
    Element(Node<'a>),
    Other,
}

pub(super) fn declare<'a>(scope: &mut Scope<'a>, name: &'a str, decl: Decl<'a>) {
    scope
        .names
        .entry(name)
        .and_modify(|d| *d = Decl::Other)
        .or_insert(decl);
}

/// Names bound by a declarator or parameter pattern. A default value could
/// have another type, and array or rest patterns lose the element type.
pub(super) fn destructure<'a>(
    scope: &mut Scope<'a>,
    owner: Node<'a>,
    pattern: Node<'a>,
    source: &'a str,
) {
    let mut pending = vec![(pattern, Vec::new())];
    while let Some((node, path)) = pending.pop() {
        let text = &source[node.byte_range()];
        match node.kind() {
            "identifier" => declare(scope, text, Decl::Value(owner, path)),
            "object_pattern" => {
                for item in node.named_children(&mut node.walk()) {
                    let mut path = path.clone();
                    match item.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let name = &source[item.byte_range()];
                            path.push(name);
                            declare(scope, name, Decl::Value(owner, path));
                        }
                        "pair_pattern" => {
                            let (Some(key), Some(value)) = (
                                item.child_by_field_name("key"),
                                item.child_by_field_name("value"),
                            ) else {
                                continue;
                            };
                            if key.kind() == "property_identifier" {
                                path.push(&source[key.byte_range()]);
                                pending.push((value, path));
                            }
                        }
                        _ => (),
                    }
                }
            }
            _ => (),
        }
    }
}

/// A place whose name can be bound in this file.
pub(super) enum Site<'a> {
    Call(usize, Node<'a>, Node<'a>),
    Argument(usize, Node<'a>),
    /// A type name with its declaration, unless that is a type parameter.
    Type(Node<'a>, Option<Node<'a>>),
    /// The name of a type behind a module or namespace.
    Qualified(Node<'a>, Node<'a>),
}

impl<'a> Site<'a> {
    pub(super) fn node(&self) -> Node<'a> {
        match self {
            Self::Call(_, node, _)
            | Self::Argument(_, node)
            | Self::Type(node, _)
            | Self::Qualified(node, _) => *node,
        }
    }
}

/// Uses of a type parameter or nested type inside the node that declares it.
pub(super) fn type_uses<'a>(
    owner: Node<'a>,
    name: Node<'a>,
    declaration: Option<Node<'a>>,
    source: &str,
    sites: &mut Vec<Site<'a>>,
) {
    let name = &source[name.byte_range()];
    let mut cursor = owner.walk();
    loop {
        let node = cursor.node();
        if node.kind() == "type_identifier"
            && &source[node.byte_range()] == name
            && node
                .parent()
                .is_none_or(|p| p.kind() != "nested_type_identifier")
        {
            sites.push(Site::Type(node, declaration));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

/// Members or value of a file-level interface or alias, for lookups from any
/// file. Primitive members can never reach a declaration.
pub(super) fn written_type<'a>(node: Node<'a>, source: &'a str) -> Option<(&'a str, String)> {
    let useful = |text: &str| text.contains(|c: char| c.is_ascii_uppercase());
    let name = &source[node.child_by_field_name("name")?.byte_range()];
    if node.child_by_field_name("type_parameters").is_some() || node.has_error() {
        // Known, but not as a text.
        return Some((name, String::new()));
    }
    let text = if let Some(value) = node.child_by_field_name("value") {
        source[value.byte_range()].to_owned()
    } else {
        let body = node.child_by_field_name("body")?;
        let members: Vec<_> = body
            .named_children(&mut body.walk())
            .filter(|n| n.kind() != "comment")
            .map(|n| &source[n.byte_range()])
            .filter(|text| useful(text))
            .collect();
        if members.is_empty() {
            return None;
        }
        format!("{{{}}}", members.join(";"))
    };
    (useful(&text) && text.len() <= MAX_SHAPE * 4).then_some((name, text))
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c == '_' || c == '$' || c.is_alphanumeric())
}

/// JSON string literal.
pub(super) fn quote(text: &str) -> String {
    let mut result = String::with_capacity(text.len() + 2);
    result.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => result.extend(['\\', c]),
            c if c < ' ' => result.push_str(&format!("\\u{:04x}", c as u32)),
            c => result.push(c),
        }
    }
    result.push('"');
    result
}

fn line(node: Node<'_>) -> usize {
    node.start_position().row + 1
}

/// Shape of a declaration: `c` for a class, `f` for others.
pub(super) fn place(tag: &str, name: &str, node: Node<'_>) -> String {
    format!("[\"{tag}\",{},{}]", quote(name), line(node))
}

fn has(node: Node<'_>, kind: &str) -> bool {
    node.children(&mut node.walk()).any(|c| c.kind() == kind)
}

/// Null values supply no members and never disagree with another alternative.
#[derive(Clone)]
enum Shape {
    Null,
    Of(String),
}

type Returns<'a> = HashMap<usize, Vec<(usize, Option<Node<'a>>)>>;

pub(super) struct Shapes<'s, 'a> {
    pub source: &'a str,
    pub scopes: &'s [Scope<'a>],
    /// Assignments to plain names, grouped by name.
    writes: HashMap<&'a str, Vec<(usize, Option<Node<'a>>)>>,
    returns: Returns<'a>,
    /// Scope of each class field, keyed by node.
    fields: HashMap<usize, usize>,
    /// Type parameters and types declared in a nested scope.
    nested_types: HashSet<&'a str>,
    members: HashMap<usize, HashMap<&'a str, Option<Node<'a>>>>,
    cache: HashMap<(usize, &'a str), Option<Shape>>,
    results: HashMap<usize, Option<Shape>>,
    steps: usize,
}

impl<'s, 'a> Shapes<'s, 'a> {
    pub(super) fn new(
        source: &'a str,
        scopes: &'s [Scope<'a>],
        writes: &[Write<'a>],
        returns: Returns<'a>,
        fields: HashMap<usize, usize>,
        nested_types: HashSet<&'a str>,
    ) -> Self {
        let mut grouped: HashMap<_, Vec<_>> = HashMap::new();
        for (scope, name, value) in writes {
            grouped.entry(*name).or_default().push((*scope, *value));
        }
        Self {
            source,
            scopes,
            writes: grouped,
            returns,
            fields,
            nested_types,
            members: HashMap::new(),
            cache: HashMap::new(),
            results: HashMap::new(),
            steps: 0,
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        &self.source[node.byte_range()]
    }

    pub(super) fn site(&mut self, site: &Site<'a>) -> Option<(String, String)> {
        match *site {
            Site::Call(scope, _, function) => self.target(scope, function),
            Site::Type(node, declaration) => {
                let name = self.text(node);
                let shape = declaration.map_or(UNKNOWN.to_owned(), |d| {
                    let tag = if d.kind().ends_with("class_declaration") || d.kind() == "class" {
                        "c"
                    } else {
                        "f"
                    };
                    format!("[\"{tag}\",{},{}]", quote(name), line(d))
                });
                Some((name.to_owned(), shape))
            }
            Site::Qualified(node, module) => {
                let name = self.text(node);
                let shape = format!("[\"q\",{},{}]", quote(self.text(module)), quote(name));
                Some((name.to_owned(), shape))
            }
            Site::Argument(scope, node) if node.kind() == "member_expression" => {
                if node.child_by_field_name("object")?.kind() != "this" {
                    return None;
                }
                let name = self.text(node.child_by_field_name("property")?);
                let (_, this) = self.this(scope)?;
                let shape = format!("[\"m\",{this},{}]", quote(name));
                Some((format!("this.{name}"), shape))
            }
            Site::Argument(scope, node) => {
                let name = self.text(node);
                let (at, _) = lookup(self.scopes, scope, name)?;
                (at != 0).then(|| (name.to_owned(), self.local(at, name)))
            }
        }
    }

    /// Name and shape of a member that is read, not called.
    pub(super) fn read(&mut self, scope: usize, node: Node<'a>) -> Option<(&'a str, String)> {
        self.steps = 0;
        let property = self.text(node.child_by_field_name("property")?);
        let object = node.child_by_field_name("object")?;
        if property == "constructor" {
            return None;
        }
        if object.kind() == "this" {
            let (_, this) = self.this(scope)?;
            return Some((property, format!("[\"m\",{this},{}]", quote(property))));
        }
        match self.member(scope, node)? {
            Shape::Of(shape) => Some((property, shape)),
            Shape::Null => None,
        }
    }

    /// Declaration of a local name that is itself the value.
    fn local(&self, at: usize, name: &str) -> String {
        match self.scopes[at].names.get(name) {
            Some(Decl::Function(node)) => format!("[\"f\",{},{}]", quote(name), line(*node)),
            Some(Decl::Value(node, path))
                if path.is_empty() && node.kind() == "variable_declarator" =>
            {
                format!("[\"f\",{},{}]", quote(name), line(*node))
            }
            Some(Decl::Class(node)) => format!("[\"c\",{},{}]", quote(name), line(*node)),
            _ => UNKNOWN.to_owned(),
        }
    }

    /// Whether a declarator only renames another module's value.
    fn required(&self, node: Node<'a>) -> bool {
        node.child_by_field_name("value")
            .is_some_and(|v| v.kind() == "call_expression" && self.text(v).starts_with("require("))
    }

    /// Reference name and shape of a call. None leaves the site to the
    /// import and global rules.
    fn target(&mut self, scope: usize, function: Node<'a>) -> Option<(String, String)> {
        self.steps = 0;
        let mut function = function;
        while matches!(
            function.kind(),
            "parenthesized_expression" | "non_null_expression"
        ) {
            function = function.named_child(0)?;
        }
        if function.kind() == "identifier" {
            let name = self.text(function);
            let (at, _) = lookup(self.scopes, scope, name)?;
            let shape = match self.scopes[at].names.get(name) {
                Some(Decl::Value(node, path)) if !path.is_empty() || self.required(*node) => {
                    match self.name(scope, name) {
                        Some(Shape::Of(shape)) => Some(shape),
                        _ => None,
                    }
                }
                _ => Some(self.local(at, name)),
            };
            return Some((name.to_owned(), shape.unwrap_or_else(|| UNKNOWN.to_owned())));
        }
        if function.kind() != "member_expression" {
            return None;
        }
        let property = self.text(function.child_by_field_name("property")?);
        let object = function.child_by_field_name("object")?;
        // The target is the member itself, not the type of a field.
        let shape = if object.kind() == "this" {
            self.this(scope)
                .map(|(_, this)| format!("[\"m\",{this},{}]", quote(property)))
        } else {
            match self.member(scope, function) {
                Some(Shape::Of(shape)) => Some(shape),
                _ => None,
            }
        }
        .unwrap_or_else(|| UNKNOWN.to_owned());
        // The extractor drops receivers with these names.
        let bare = matches!(self.text(object), "self" | "cls");
        if object.kind() == "identifier" && !bare {
            let name = self.text(object);
            (shape != UNKNOWN || lookup(self.scopes, scope, name).is_some())
                .then(|| (format!("{name}.{property}"), shape))
        } else {
            Some((property.to_owned(), shape))
        }
    }

    fn of(shape: String) -> Option<Shape> {
        (shape.len() <= MAX_SHAPE).then_some(Shape::Of(shape))
    }

    fn wrap(tag: &str, shape: Shape) -> Option<Shape> {
        match shape {
            Shape::Of(inner) => Self::of(format!("[\"{tag}\",{inner}]")),
            Shape::Null => None,
        }
    }

    fn step(shape: Shape, name: &str) -> Option<Shape> {
        match shape {
            Shape::Of(inner) => Self::of(format!("[\"m\",{inner},{}]", quote(name))),
            Shape::Null => None,
        }
    }

    fn agree(shapes: Vec<Shape>) -> Option<Shape> {
        let mut found: Vec<String> = Vec::new();
        for shape in shapes {
            if let Shape::Of(shape) = shape {
                if !found.contains(&shape) {
                    found.push(shape);
                }
            }
        }
        match found.len() {
            0 => Some(Shape::Null),
            1 => found.pop().map(Shape::Of),
            _ => Self::of(format!("[\"|\",{}]", found.join(","))),
        }
    }

    /// A written type. Names that a file-level lookup would confuse are out.
    fn written(&self, scope: usize, ty: Node<'a>) -> Option<Shape> {
        if ty.has_error() {
            return None;
        }
        let text = self.text(ty);
        let mut words = text
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
            .filter(|w| !w.is_empty());
        let query = text.contains("typeof");
        if words.any(|w| {
            self.nested_types.contains(w)
                || query && lookup(self.scopes, scope, w).is_some_and(|(at, _)| at != 0)
        }) {
            return None;
        }
        Self::of(format!("[\"t\",{}]", quote(text)))
    }

    fn annotation(&mut self, scope: usize, node: Node<'a>) -> Option<Option<Shape>> {
        let ty = node.child_by_field_name("type")?;
        let ty = (ty.kind() == "type_annotation").then(|| ty.named_child(0));
        Some(ty.flatten().and_then(|ty| {
            self.written(scope, ty)
                .or_else(|| self.local_instance(scope, ty))
        }))
    }

    /// InstanceType<typeof Name> for a class bound in a nested scope.
    fn local_instance(&mut self, scope: usize, ty: Node<'a>) -> Option<Shape> {
        let (name, query) = generic(concrete(ty, self.source)?, self.source)?;
        let class = query.named_child(0)?;
        if name != "InstanceType" || query.kind() != "type_query" || class.kind() != "identifier" {
            return None;
        }
        let class = self.name(scope, self.text(class))?;
        Self::wrap("n", class)
    }

    fn name(&mut self, scope: usize, name: &'a str) -> Option<Shape> {
        let Some((at, _)) = lookup(self.scopes, scope, name) else {
            return Self::of(format!("[\"v\",{}]", quote(name)));
        };
        if let Some(found) = self.cache.get(&(at, name)) {
            return found.clone();
        }
        // A declaration that depends on itself has no other evidence.
        self.cache.insert((at, name), None);
        let shape = self.declared(at, name);
        // Only a finished search is final, not one that ran out of steps.
        self.cache.insert((at, name), shape.clone());
        shape
    }

    fn declared(&mut self, at: usize, name: &'a str) -> Option<Shape> {
        match self.scopes[at].names.get(name)?.clone() {
            Decl::Function(node) => Self::of(format!("[\"f\",{},{}]", quote(name), line(node))),
            Decl::Class(node) => Self::of(format!("[\"c\",{},{}]", quote(name), line(node))),
            Decl::Element(statement) => {
                let right = statement.child_by_field_name("right")?;
                let scope = self.scopes[at].parent?;
                let list = self.value(scope, right)?;
                Self::wrap("e", list)
            }
            Decl::Value(node, path) => {
                let mut shape = if node.kind() == "variable_declarator" {
                    self.variable(at, node, name, path.is_empty())?
                } else {
                    match self.annotation(at, node) {
                        Some(ty) => ty?,
                        None => self.contextual(at, node)?,
                    }
                };
                for key in path {
                    shape = Self::step(shape, key)?;
                }
                Some(shape)
            }
            Decl::Other => None,
        }
    }

    fn variable(&mut self, at: usize, node: Node<'a>, name: &'a str, plain: bool) -> Option<Shape> {
        if let Some(ty) = self.annotation(at, node) {
            return ty;
        }
        let mut shapes = Vec::new();
        match node.child_by_field_name("value") {
            Some(value) => shapes.push(self.value(at, value)?),
            None if !plain => return None,
            None => (),
        }
        for (scope, value) in self.writes.get(name).cloned().unwrap_or_default() {
            if lookup(self.scopes, scope, name).map(|(found, _)| found) == Some(at) {
                if !plain {
                    return None;
                }
                shapes.push(self.value(scope, value?)?);
            }
        }
        Self::agree(shapes)
    }

    /// First parameter of a callback, typed by the call that receives it.
    fn contextual(&mut self, at: usize, parameter: Node<'a>) -> Option<Shape> {
        let mut list = parameter;
        if !matches!(
            parameter.parent()?.kind(),
            "arrow_function" | "function_expression"
        ) {
            list = parameter.parent()?;
            if list.named_child(0)?.id() != parameter.id() {
                return None;
            }
        }
        let function = list.parent()?;
        let arguments = function.parent()?;
        if !matches!(function.kind(), "arrow_function" | "function_expression")
            || arguments.kind() != "arguments"
            || arguments.named_child(0)?.id() != function.id()
        {
            return None;
        }
        let callee = arguments.parent()?.child_by_field_name("function")?;
        if callee.kind() != "member_expression" {
            return None;
        }
        let tag = match self.text(callee.child_by_field_name("property")?) {
            "then" => "w",
            "forEach" | "map" | "filter" | "some" | "every" | "find" | "findIndex" | "flatMap" => {
                "e"
            }
            _ => return None,
        };
        let scope = self.scopes[at].parent?;
        let object = self.value(scope, callee.child_by_field_name("object")?)?;
        Self::wrap(tag, object)
    }

    fn this(&self, scope: usize) -> Option<(Node<'a>, String)> {
        let (class, is_static) = self.scopes[scope].this?;
        let name = self.text(class.child_by_field_name("name")?);
        let tag = if is_static { "c" } else { "i" };
        Some((
            class,
            format!("[\"{tag}\",{},{}]", quote(name), line(class)),
        ))
    }

    /// Fields, parameter properties and methods of a class by name. Static and
    /// instance members, and accessor pairs, share one namespace here, so a
    /// repeated name is None.
    fn class_member(&mut self, class: Node<'a>, name: &str) -> Option<Option<Node<'a>>> {
        let source = self.source;
        self.members
            .entry(class.id())
            .or_insert_with(|| {
                let mut found: HashMap<&'a str, Option<Node<'a>>> = HashMap::new();
                let mut add = |name: &'a str, node| {
                    found
                        .entry(name)
                        .and_modify(|n| *n = None)
                        .or_insert(Some(node));
                };
                let Some(body) = class.child_by_field_name("body") else {
                    return found;
                };
                for item in body.named_children(&mut body.walk()) {
                    let key = item
                        .child_by_field_name("name")
                        .or_else(|| item.child_by_field_name("property"));
                    let Some(key) = key else {
                        continue;
                    };
                    let key = &source[key.byte_range()];
                    match item.kind() {
                        "public_field_definition" | "field_definition" => add(key, item),
                        "method_definition" if key == "constructor" => {
                            let Some(list) = item.child_by_field_name("parameters") else {
                                continue;
                            };
                            for parameter in list.named_children(&mut list.walk()) {
                                if has(parameter, "accessibility_modifier")
                                    || has(parameter, "readonly")
                                {
                                    if let Some(p) = parameter.child_by_field_name("pattern") {
                                        add(&source[p.byte_range()], parameter);
                                    }
                                }
                            }
                        }
                        "method_definition" => add(key, item),
                        _ => (),
                    }
                }
                found
            })
            .get(name)
            .copied()
    }

    fn member(&mut self, scope: usize, node: Node<'a>) -> Option<Shape> {
        let object = node.child_by_field_name("object")?;
        let property = node.child_by_field_name("property")?;
        if !matches!(
            property.kind(),
            "property_identifier" | "private_property_identifier"
        ) {
            return None;
        }
        let name = self.text(property);
        if object.kind() == "super" {
            let (_, this) = self.this(scope)?;
            return Self::of(format!("[\"m\",[\"s\",{this}],{}]", quote(name)));
        }
        if object.kind() == "this" {
            let (class, this) = self.this(scope)?;
            let step = Self::of(format!("[\"m\",{this},{}]", quote(name)));
            return match self.class_member(class, name) {
                Some(None) => None,
                Some(Some(item)) if item.kind() != "method_definition" => {
                    let at = self.fields.get(&item.id()).copied().unwrap_or(scope);
                    match self.annotation(at, item) {
                        Some(ty) => ty,
                        None => {
                            let value = item.child_by_field_name("value")?;
                            // A field that holds a function is its own node.
                            if matches!(value.kind(), "arrow_function" | "function_expression") {
                                return step;
                            }
                            self.value(at, value)
                        }
                    }
                }
                _ => step,
            };
        }
        let object = self.value(scope, object)?;
        Self::step(object, name)
    }

    /// Declared result of a function in this file, or the agreeing results of
    /// its return statements.
    fn result(&mut self, scope: usize, function: Node<'a>) -> Option<Shape> {
        if let Some(ty) = function.child_by_field_name("return_type") {
            let ty = (ty.kind() == "type_annotation").then(|| ty.named_child(0))??;
            return self.written(scope, ty);
        }
        if has(function, "*") || function.kind().starts_with("generator") {
            return None;
        }
        if let Some(found) = self.results.get(&function.id()) {
            return found.clone();
        }
        self.results.insert(function.id(), None);
        let mut shapes = Vec::new();
        for (at, value) in self.returns.get(&function.id()).cloned()? {
            shapes.push(match value {
                Some(value) => self.value(at, value)?,
                None => Shape::Null,
            });
        }
        let mut shape = Self::agree(shapes);
        if has(function, "async") {
            shape = shape.and_then(|s| Self::wrap("p", s));
        }
        self.results.insert(function.id(), shape.clone());
        shape
    }

    /// The function that a callee names when it is declared in this file.
    fn local_function(&mut self, scope: usize, callee: Node<'a>) -> Option<(usize, Node<'a>)> {
        if callee.kind() == "identifier" {
            let name = self.text(callee);
            let (at, _) = lookup(self.scopes, scope, name)?;
            let node = match self.scopes[at].names.get(name)? {
                Decl::Function(node) => *node,
                Decl::Value(node, path)
                    if path.is_empty()
                        && node.kind() == "variable_declarator"
                        && node.child_by_field_name("type").is_none()
                        && !self.writes.contains_key(name) =>
                {
                    node.child_by_field_name("value")
                        .filter(|v| matches!(v.kind(), "arrow_function" | "function_expression"))?
                }
                _ => return None,
            };
            return Some((at, node));
        }
        if callee.kind() != "member_expression"
            || callee.child_by_field_name("object")?.kind() != "this"
        {
            return None;
        }
        let (class, _) = self.this(scope)?;
        let name = self.text(callee.child_by_field_name("property")?);
        let item = self.class_member(class, name)??;
        (item.kind() == "method_definition").then_some((scope, item))
    }

    fn call(&mut self, scope: usize, node: Node<'a>) -> Option<Shape> {
        let callee = node.child_by_field_name("function")?;
        let argument = || {
            let list = node.child_by_field_name("arguments")?;
            let arg = list.named_child(0)?;
            (arg.kind() == "string" && list.named_child_count() == 1).then_some(arg)
        };
        let spec = |arg: Node<'_>| {
            let text = arg.named_child(0)?;
            (arg.named_child_count() == 1 && text.kind() == "string_fragment")
                .then(|| quote(self.text(text)))
        };
        if callee.kind() == "import" {
            return Self::of(format!("[\"im\",{}]", spec(argument()?)?));
        }
        if callee.kind() == "identifier"
            && self.text(callee) == "require"
            && lookup(self.scopes, scope, "require").is_none()
        {
            return Self::of(format!("[\"w\",[\"im\",{}]]", spec(argument()?)?));
        }
        if let Some((at, function)) = self.local_function(scope, callee) {
            return self.result(at, function);
        }
        let shape = self.value(scope, callee)?;
        Self::wrap("()", shape)
    }

    fn value(&mut self, scope: usize, node: Node<'a>) -> Option<Shape> {
        self.steps += 1;
        if self.steps > MAX_STEPS * 8 {
            return None;
        }
        match node.kind() {
            "null" | "undefined" => Some(Shape::Null),
            "identifier" if self.text(node) == "undefined" => Some(Shape::Null),
            "identifier" => self.name(scope, self.text(node)),
            "this" => self.this(scope).and_then(|(_, shape)| Self::of(shape)),
            "parenthesized_expression" | "non_null_expression" | "satisfies_expression" => {
                self.value(scope, node.named_child(0)?)
            }
            "as_expression" => match node.named_child(1) {
                Some(ty) => self.written(scope, ty),
                None => self.value(scope, node.named_child(0)?),
            },
            "member_expression" => self.member(scope, node),
            "subscript_expression" => {
                let list = self.value(scope, node.child_by_field_name("object")?)?;
                Self::wrap("e", list)
            }
            "call_expression" => self.call(scope, node),
            "new_expression" => {
                let class = node.child_by_field_name("constructor")?;
                if class.kind() == "identifier"
                    && matches!(self.text(class), "Map" | "Set" | "Array")
                    && lookup(self.scopes, scope, self.text(class)).is_none()
                {
                    let args = node.child_by_field_name("type_arguments")?;
                    self.written(scope, args)?;
                    let ty = format!("{}{}", self.text(class), self.text(args));
                    return Self::of(format!("[\"t\",{}]", quote(&ty)));
                }
                let class = self.value(scope, class)?;
                Self::wrap("n", class)
            }
            "await_expression" => {
                let last = node.named_child_count().checked_sub(1)?;
                let shape = self.value(scope, node.named_child(last)?)?;
                Self::wrap("w", shape)
            }
            "ternary_expression" => {
                let a = self.value(scope, node.child_by_field_name("consequence")?)?;
                let b = self.value(scope, node.child_by_field_name("alternative")?)?;
                Self::agree(vec![a, b])
            }
            "binary_expression" => {
                let right = node.child_by_field_name("right")?;
                match self.text(node.child_by_field_name("operator")?) {
                    "&&" => self.value(scope, right),
                    "||" | "??" => {
                        let a = self.value(scope, node.child_by_field_name("left")?)?;
                        let b = self.value(scope, right)?;
                        Self::agree(vec![a, b])
                    }
                    _ => None,
                }
            }
            "assignment_expression" => self.value(scope, node.child_by_field_name("right")?),
            "object" => {
                let mut items: Vec<(&str, String)> = Vec::new();
                for item in node.named_children(&mut node.walk()) {
                    let (key, shape) = match item.kind() {
                        "pair" => {
                            let key = item.child_by_field_name("key")?;
                            if key.kind() != "property_identifier" {
                                continue;
                            }
                            let value = item.child_by_field_name("value")?;
                            (self.text(key), self.value(scope, value))
                        }
                        "shorthand_property_identifier" => {
                            let name = self.text(item);
                            (name, self.name(scope, name))
                        }
                        "comment" | "method_definition" => continue,
                        _ => return None,
                    };
                    if let Some(Shape::Of(shape)) = shape {
                        if identifier(key) && !items.iter().any(|(k, _)| *k == key) {
                            items.push((key, shape));
                        }
                    }
                }
                let body: Vec<_> = items
                    .iter()
                    .map(|(key, shape)| format!("{}:{shape}", quote(key)))
                    .collect();
                Self::of(format!("[\"o\",{{{}}}]", body.join(",")))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    /// Shape of every site spelled `name`, in source order.
    fn shapes(language: &str, source: &str, name: &str) -> Vec<String> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for(language).unwrap())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error(), "{source}");
        let mut rows = super::super::factories(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        rows.retain(|r| r.0 != 0 && r.2 == name && r.3.starts_with('['));
        rows.into_iter().map(|r| r.3).collect()
    }

    fn one(source: &str, name: &str) -> String {
        let found = shapes("typescript", source, name);
        assert_eq!(found.len(), 1, "{source} {found:?}");
        found[0].clone()
    }

    #[test]
    fn local_names_point_at_their_own_declaration() {
        let source = "function a() { function f() {} f(); }\nfunction b() {\n const f = () => 1;\n f(); }\nfunction c(f: any) { f(); g(); }";
        assert_eq!(
            shapes("typescript", source, "f"),
            ["[\"f\",\"f\",1]", "[\"f\",\"f\",3]", "[]"]
        );
        // An unbound name is left to the import rules.
        assert!(shapes("typescript", source, "g").is_empty());
        assert_eq!(one("function a({ f }) { f(); }", "f"), "[]");
        assert_eq!(one("var f = x; var f = () => 1; f();", "f"), "[]");
        assert_eq!(one("function a(f: any) { run(f); }", "f"), "[]");
    }

    #[test]
    fn receivers_follow_written_types_and_results() {
        for (source, shape) in [
            (
                "function f(x: A | null) { x!.m(); }",
                r#"["m",["t","A | null"],"m"]"#,
            ),
            (
                "class C { private a: A; f() { this.a.m(); } }",
                r#"["m",["t","A"],"m"]"#,
            ),
            (
                "class C { constructor(private a: A) {} f() { (() => this.a.m())(); } }",
                r#"["m",["t","A"],"m"]"#,
            ),
            (
                "function f() { S.open().m(); }",
                r#"["m",["()",["m",["v","S"],"open"]],"m"]"#,
            ),
            (
                "async function f() { (await import('./a')).S.m(); }",
                r#"["m",["m",["w",["im","./a"]],"S"],"m"]"#,
            ),
        ] {
            assert_eq!(one(source, "m"), shape, "{source}");
        }
        let source = "let x: A; beforeEach(() => { x = make(); }); it(() => { x.m(); });";
        assert_eq!(one(source, "x.m"), r#"["m",["t","A"],"m"]"#);
        let source = "async function s() { const x = new A(); return { x }; }\nasync function f() { const { x } = await s(); x.m(); }";
        assert_eq!(
            one(source, "x.m"),
            r#"["m",["m",["w",["p",["o",{"x":["n",["v","A"]]}]]],"x"],"m"]"#
        );
    }

    #[test]
    fn unknown_receivers_never_fall_back_to_a_name() {
        for source in [
            "function f(x) { x.a.m(); }",
            "function f<A>(x: A) { x!.m(); }",
            "function f() { this.a.m(); }",
            "class C { static a: A; }  const o = { f() { this.a.m(); } };",
            "class C { a: A; f() { function g() { this.a.m(); } } }",
            "class C { get a() { return 1; } set a(v) {} f() { this.a.m(); } }",
            "function f() { let x = new A(); [x] = list; x!.m(); }",
            "function f() { for (const x of list) x!.m(); }",
            "function f(x) { const y = x; const z = y; z!.m(); }",
        ] {
            let shape = one(source, "m");
            assert!(
                shape == "[]" || shape.starts_with(r#"["m",["e",["v","#),
                "{source} {shape}"
            );
        }
        // An unknown assignment stays in the alternatives and vetoes them.
        let mixed = "function f() { let x = new A(); x = other[0]; x!.m(); }";
        assert_eq!(
            one(mixed, "m"),
            r#"["m",["|",["n",["v","A"]],["e",["v","other"]]],"m"]"#
        );
        let cycle = "function f() { const a = b; const b = a; a!.m(); }";
        assert_eq!(one(cycle, "m"), "[]");
    }

    #[test]
    fn type_parameters_and_nested_types_keep_their_own_uses() {
        let source = "function f<T>(x: T) { interface T2 { a: T }\n let y: T2; }\nlet z: T;";
        assert_eq!(shapes("typescript", source, "T"), ["[]", "[]", "[]"]);
        assert_eq!(
            shapes("typescript", source, "T2"),
            [r#"["f","T2",1]"#, r#"["f","T2",1]"#]
        );
    }

    #[test]
    fn qualified_types_keep_their_module() {
        let source = "import * as ns from './a';\nfunction f<A>(x: ns.A, y: A) {}";
        assert_eq!(
            shapes("typescript", source, "A"),
            ["[]", r#"["q","ns","A"]"#, "[]"]
        );
    }

    #[test]
    fn long_chains_stop_and_columns_count_utf16() {
        let chain = format!(
            "function f() {{ a{}.m(); }}",
            format!(".{}()", "b".repeat(200)).repeat(20)
        );
        assert_eq!(one(&chain, "m"), "[]");
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for("typescript").unwrap())
            .unwrap();
        let source = "'\u{1f600}'; new A().m();";
        let tree = parser.parse(source, None).unwrap();
        let rows = super::super::factories(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        assert!(rows.iter().any(|r| r.2 == "m" && r.1 == 6));
    }
}
