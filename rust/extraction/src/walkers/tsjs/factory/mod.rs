// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Syntax evidence only. The caller resolves the factory and its return type.
use evidence::{Evidence, Finder};
use shape::{declare, destructure, Decl, Shapes, Site};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

mod evidence;
mod shape;
mod uses;

const MAX_NODES: usize = 250_000;
const MAX_DEPTH: usize = 256;
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

struct Factory {
    ready: usize,
    callee: String,
    awaited: bool,
}

enum Binding<'a> {
    Loader(&'a str),
    Factory(Factory),
    MapValue(usize, &'a str),
    NestedFunction(u32),
    // The parameter node, if its syntax can carry a type.
    Parameter(Option<Node<'a>>),
    // A const or let declarator without a direct factory. True for let.
    Declared(Node<'a>, bool),
    // The for...of statement that declares this name.
    Element(Node<'a>),
    Other,
}

#[derive(Default)]
struct Scope<'a> {
    parent: Option<usize>,
    var_scope: usize,
    // Local declarations mask outer bindings even before initialization.
    dynamic: HashMap<&'a str, (usize, Module<'a>, bool)>,
    bindings: HashMap<&'a str, Binding<'a>>,
    names: HashMap<&'a str, Decl<'a>>,
    // Enclosing class of `this`, and whether `this` is the class itself.
    this: Option<(Node<'a>, bool)>,
    function: usize,
}

/// Class that owns a member, from the ancestors of its body's children.
fn owner<'a>(ancestors: &[(Node<'a>, usize)], member: Node<'a>) -> Option<(Node<'a>, bool)> {
    let [.., (class, _), (body, _)] = ancestors else {
        return None;
    };
    let is_static = member
        .children(&mut member.walk())
        .any(|c| c.kind() == "static");
    (body.kind() == "class_body").then_some((*class, is_static))
}

fn lookup<'s, 'a>(
    scopes: &'s [Scope<'a>],
    mut at: usize,
    name: &str,
) -> Option<(usize, &'s Binding<'a>)> {
    loop {
        if let Some(binding) = scopes[at].bindings.get(name) {
            return Some((at, binding));
        }
        at = scopes[at].parent?;
    }
}

fn member<'a>(node: Node<'a>, allow_optional: bool) -> Option<(Node<'a>, Node<'a>)> {
    if node.kind() != "member_expression"
        || (!allow_optional && node.child_by_field_name("optional_chain").is_some())
    {
        return None;
    }
    let property = node.child_by_field_name("property")?;
    (property.kind() == "property_identifier")
        .then_some((node.child_by_field_name("object")?, property))
}

fn callee(call: Node<'_>, allow_optional: bool) -> Option<Node<'_>> {
    if call.kind() != "call_expression"
        || call.has_error()
        || call.child_by_field_name("arguments")?.kind() != "arguments"
        || !allow_optional && call.child_by_field_name("optional_chain").is_some()
        || !allow_optional
            && call
                .child_by_field_name("arguments")?
                .prev_sibling()?
                .kind()
                == "?."
    {
        return None;
    }
    call.child_by_field_name("function")
}

// A declared factory result also covers a let assigned in separate branches.
// Keep the owner symbolic so provider edits invalidate its resolved methods.
fn awaited_result(decl: Node<'_>, source: &str) -> Option<Factory> {
    fn inner<'a>(ty: Node<'a>, expected: &str, source: &str) -> Option<Node<'a>> {
        if ty.kind() != "generic_type"
            || source.get(ty.child_by_field_name("name")?.byte_range())? != expected
        {
            return None;
        }
        let args = ty.child_by_field_name("type_arguments")?;
        (args.named_child_count() == 1).then(|| args.named_child(0))?
    }
    let annotation = decl.child_by_field_name("type")?;
    if annotation.has_error() || annotation.named_child_count() != 1 {
        return None;
    }
    let result = inner(annotation.named_child(0)?, "Awaited", source)?;
    let query = inner(result, "ReturnType", source)?;
    if query.kind() != "type_query" || query.named_child_count() != 1 {
        return None;
    }
    let (owner, property) = member(query.named_child(0)?, false)?;
    if owner.kind() != "identifier" {
        return None;
    }
    let owner = source.get(owner.byte_range())?;
    let property = source.get(property.byte_range())?;
    Some(Factory {
        ready: decl.end_byte(),
        callee: format!("{owner}.{property}"),
        awaited: true,
    })
}

// A module-level const with an explicit value type is stable across closures.
// Leave nested, annotated or structurally typed maps to the compiler.
fn map_value<'a>(parent: Node<'_>, decl: Node<'_>, source: &'a str) -> Option<Binding<'a>> {
    let value = decl.child_by_field_name("value")?;
    if value.kind() != "new_expression"
        || parent.child_by_field_name("kind")?.kind() != "const"
        || decl.child_by_field_name("type").is_some()
        || &source[value.child_by_field_name("constructor")?.byte_range()] != "Map"
    {
        return None;
    }
    let args = value.child_by_field_name("type_arguments")?;
    let ty = args.named_child(1)?;
    (args.named_child_count() == 2 && ty.kind() == "type_identifier")
        .then(|| Binding::MapValue(decl.end_byte(), &source[ty.byte_range()]))
}

fn awaitable(value: Node<'_>) -> Option<(Node<'_>, bool)> {
    if value.kind() == "await_expression" {
        let last = value.named_child_count().checked_sub(1)?;
        return Some((value.named_child(last)?, true));
    }
    Some((value, false))
}

fn initializer(parent: Node<'_>, decl: Node<'_>, source: &str) -> Option<Factory> {
    let kind = parent.child_by_field_name("kind")?.kind();
    if kind == "let" && decl.child_by_field_name("value").is_none() {
        return awaited_result(decl, source);
    }
    if kind != "const" || decl.child_by_field_name("type").is_some() {
        return None;
    }
    let value = decl.child_by_field_name("value")?;
    // A null branch contributes no methods. Keep the constructor symbolic
    // so the resolver can check its class against the current snapshot.
    if value.kind() == "ternary_expression" && !value.has_error() {
        let a = value.child_by_field_name("consequence")?;
        let b = value.child_by_field_name("alternative")?;
        let new = match (a.kind(), b.kind()) {
            ("new_expression", "null") => a,
            ("null", "new_expression") => b,
            _ => return None,
        };
        let class = new.child_by_field_name("constructor")?;
        if class.kind() != "identifier" {
            return None;
        }
        return Some(Factory {
            ready: decl.end_byte(),
            callee: format!("new {}", source.get(class.byte_range())?),
            awaited: false,
        });
    }
    let (call, awaited) = awaitable(value)?;
    let function = callee(call, false)?;
    let name = if function.kind() == "identifier" {
        source.get(function.byte_range())?.to_owned()
    } else {
        let (owner, property) = member(function, false)?;
        if !matches!(owner.kind(), "identifier" | "this") {
            return None;
        }
        if owner.kind() == "this" {
            // Only a class method supplies a receiver we can identify.
            // Object literal methods and ordinary nested functions rebind this.
            let mut parent = parent;
            loop {
                parent = parent.parent()?;
                match parent.kind() {
                    "method_definition" if parent.parent()?.kind() == "class_body" => break,
                    "statement_block" | "arrow_function" | "if_statement" | "try_statement"
                    | "catch_clause" | "finally_clause" => (),
                    _ => return None,
                }
            }
        }
        let owner = source.get(owner.byte_range())?;
        let property = source.get(property.byte_range())?;
        format!("{owner}.{property}")
    };
    Some(Factory {
        ready: decl.end_byte(),
        callee: name,
        awaited,
    })
}

// Follow only binding positions, never property keys, default values or TS types.
fn mask<'a>(scope: &mut Scope<'a>, pattern: Node<'_>, source: &'a str) {
    let mut pending = vec![pattern];
    while let Some(node) = pending.pop() {
        let field = match node.kind() {
            "identifier" | "type_identifier" | "shorthand_property_identifier_pattern" => {
                if let Some(name) = source.get(node.byte_range()) {
                    scope.bindings.insert(name, Binding::Other);
                }
                continue;
            }
            "formal_parameters" | "object_pattern" | "array_pattern" | "rest_pattern" => {
                pending.extend(node.named_children(&mut node.walk()));
                continue;
            }
            "required_parameter" | "optional_parameter" => {
                pending.extend(
                    node.child_by_field_name("pattern")
                        .or_else(|| node.child_by_field_name("name")),
                );
                continue;
            }
            "pair_pattern" => "value",
            "assignment_pattern" | "object_assignment_pattern" => "left",
            _ => continue,
        };
        pending.extend(node.child_by_field_name(field));
    }
}

#[derive(Clone, Copy)]
enum Module<'a> {
    Literal(&'a str),
    Loader(&'a str),
}

impl<'a> Module<'a> {
    fn resolve(self, scopes: &[Scope<'a>], mut at: usize) -> Option<&'a str> {
        let loader = match self {
            Self::Literal(spec) => return Some(spec),
            Self::Loader(name) => name,
        };
        loop {
            if let Some(binding) = scopes[at].bindings.get(loader) {
                return match binding {
                    Binding::Loader(spec) => Some(*spec),
                    _ => None,
                };
            }
            at = scopes[at].parent?;
        }
    }
}

// An explicit module return type corroborates a literal import. A loader
// with a second return path could select a different module at runtime.
fn loader<'a>(function: Node<'_>, source: &'a str) -> Option<&'a str> {
    let ty = source.get(function.child_by_field_name("return_type")?.byte_range())?;
    if !ty.contains("typeof import(") {
        return None;
    }
    let body = function.child_by_field_name("body")?;
    let mut stmt = body.named_child(0)?;
    if body.named_child_count() != 1 {
        return None;
    }
    if stmt.kind() == "try_statement" {
        if stmt.child_by_field_name("finalizer").is_some() {
            return None;
        }
        let catch = stmt.child_by_field_name("handler")?;
        if source.get(catch.byte_range())?.contains("return") {
            return None;
        }
        let inner = stmt.child_by_field_name("body")?;
        if inner.named_child_count() != 1 {
            return None;
        }
        stmt = inner.named_child(0)?;
    }
    if stmt.kind() != "return_statement" {
        return None;
    }
    let mut call = stmt.named_child(0)?;
    if call.kind() == "await_expression" {
        call = call.named_child(0)?;
    }
    let spec = literal_import(call, source)?;
    let annotation = ty
        .strip_prefix(':')?
        .trim()
        .strip_prefix("Promise<typeof import(")?
        .strip_suffix(")>")?;
    let quoted = source.get(
        call.child_by_field_name("arguments")?
            .named_child(0)?
            .byte_range(),
    )?;
    (annotation == quoted).then_some(spec)
}

fn dynamic_module<'a>(parent: Node<'_>, decl: Node<'_>, source: &'a str) -> Option<Module<'a>> {
    if parent.child_by_field_name("kind")?.kind() != "const" {
        return None;
    }
    let value = decl.child_by_field_name("value")?;
    if value.kind() != "await_expression" {
        return None;
    }
    let call = value.named_child(0)?;
    let target = callee(call, false)?;
    if target.kind() == "identifier"
        && call.child_by_field_name("arguments")?.named_child_count() == 0
    {
        return Some(Module::Loader(source.get(target.byte_range())?));
    }
    literal_import(call, source).map(Module::Literal)
}

fn literal_import<'a>(call: Node<'_>, source: &'a str) -> Option<&'a str> {
    if callee(call, false)?.kind() != "import" {
        return None;
    }
    let arg = call.child_by_field_name("arguments")?.named_child(0)?;
    if arg.kind() != "string" || arg.named_child_count() != 1 {
        return None;
    }
    let fragment = arg.named_child(0)?;
    if fragment.kind() != "string_fragment" {
        return None;
    }
    let spec = source.get(fragment.byte_range())?;
    (spec.starts_with("./") || spec.starts_with("../")).then_some(spec)
}

// Direct parameters can mask a project function in a nested closure.
// A default value can be overridden by the caller. Destructured bindings
// can be exports of dynamic imports, so keep those out of this classification.
fn mark_parameter<'a>(scope: &mut Scope<'a>, node: Node<'a>, source: &'a str) {
    let pattern = match node.kind() {
        "identifier" => node,
        "assignment_pattern" => {
            let Some(left) = node.child_by_field_name("left") else {
                return;
            };
            left
        }
        "required_parameter" | "optional_parameter" => {
            let Some(pattern) = node.child_by_field_name("pattern") else {
                return;
            };
            pattern
        }
        _ => return,
    };
    if pattern.kind() == "identifier" {
        let typed = node.child_by_field_name("type").map(|_| node);
        scope
            .bindings
            .insert(&source[pattern.byte_range()], Binding::Parameter(typed));
    }
}

// Lookup a factory owner in the initializer's scope. A parameter or local
// variable masks an outer class or import.
fn bind(scopes: &[Scope<'_>], mut scope: usize, factory: &Factory) -> Option<Evidence> {
    let constructor = factory.callee.strip_prefix("new ");
    let owner = constructor.unwrap_or(factory.callee.split('.').next()?);
    let mut module = None;
    let mut default = false;
    let mut nested = None;
    loop {
        if owner == "this" {
            break;
        }
        if let Some(&(ready, origin, is_default)) = scopes[scope].dynamic.get(owner) {
            if constructor.is_some() || ready > factory.ready {
                return None;
            }
            module = Some(origin.resolve(scopes, scope)?);
            default = is_default;
            break;
        }
        if scope == 0 {
            break;
        }
        if let Some(binding) = scopes[scope].bindings.get(owner) {
            if let Binding::NestedFunction(line) = binding {
                if owner == factory.callee {
                    nested = Some(*line);
                    break;
                }
            }
            return None;
        }
        scope = scopes[scope].parent?;
    }
    Some(Evidence {
        callee: if default {
            format!("default.{}", factory.callee.split_once('.')?.1)
        } else {
            factory.callee.clone()
        },
        awaited: factory.awaited,
        module: module.map(str::to_owned),
        nested,
    })
}

/// A site can have several rows when a variable is assigned more than once.
/// The resolver must find the same class for each of them. A callee that
/// starts with a bracket is a shape for the whole reference name. Line zero
/// holds the text of a file-level interface or alias, or the first and last
/// line of a namespace.
pub(super) fn factories<'a>(
    root: Node<'a>,
    source: &'a str,
    parameters: &mut Vec<(u32, u32, String)>,
    collection_calls: &mut Vec<(u32, u32, String)>,
    uses: &mut Vec<crate::walkers::Use>,
) -> Vec<crate::walkers::FactorySite> {
    collection_calls.clear();
    uses.clear();
    if root.descendant_count() > MAX_NODES {
        return Vec::new();
    }
    let mut collections = super::collections::Collections::new(source);
    let mut map_import = false;
    let mut scopes = vec![Scope::default()];
    let mut calls = Vec::new();
    let mut writes = Vec::new();
    let mut local_types = HashSet::new();
    let mut nested_types = HashSet::new();
    let mut targets = Vec::new();
    let mut types = Vec::new();
    let mut spaces = Vec::new();
    let mut returns: HashMap<usize, Vec<(usize, Option<Node>)>> = HashMap::new();
    let mut fields = HashMap::new();
    let mut opened = HashMap::new();
    // Retain only the active ancestor chain. A wide block needs no
    // pending sibling buffer, and declarators can read their parent directly.
    let mut cursor = root.walk();
    let mut ancestors: Vec<(Node, usize)> = Vec::new();
    let mut scope = 0usize;
    'walk: loop {
        let node = cursor.node();
        let depth = ancestors.len();
        // A partial walk could miss shadowing declarations. Discard the whole result.
        if depth >= MAX_DEPTH && node.named_child_count() > 0 {
            return Vec::new();
        }
        let inherited = scope;
        let kind = node.kind();
        if let Some(scan) = &mut collections {
            scan.observe(node, kind, source);
        }
        let function = matches!(
            kind,
            "function_declaration"
                | "generator_function_declaration"
                | "function_expression"
                | "generator_function"
                | "arrow_function"
                | "method_definition"
        );
        if matches!(
            kind,
            "function_declaration"
                | "generator_function_declaration"
                | "class_declaration"
                | "abstract_class_declaration"
                | "enum_declaration"
        ) {
            if let Some(name) = node.child_by_field_name("name") {
                mask(&mut scopes[scope], name, source);
                if scope != 0 && !function {
                    local_types.insert(&source[name.byte_range()]);
                    nested_types.insert(&source[name.byte_range()]);
                    if let Some(&(block, _)) = ancestors.last() {
                        shape::type_uses(block, name, Some(node), source, &mut targets);
                    }
                }
                let decl = match kind {
                    "enum_declaration" => Decl::Other,
                    "class_declaration" | "abstract_class_declaration" => Decl::Class(node),
                    _ => Decl::Function(node),
                };
                declare(&mut scopes[scope], &source[name.byte_range()], decl);
                if scope != 0
                    && kind == "function_declaration"
                    && node.child_by_field_name("return_type").is_some()
                {
                    scopes[scope].bindings.insert(
                        &source[name.byte_range()],
                        Binding::NestedFunction(node.start_position().row as u32 + 1),
                    );
                }
                if scope == 0 && kind == "function_declaration" {
                    if let Some(spec) = loader(node, source) {
                        scopes[0]
                            .bindings
                            .insert(&source[name.byte_range()], Binding::Loader(spec));
                    }
                }
            }
        }
        if function
            || matches!(
                kind,
                "statement_block"
                    | "for_statement"
                    | "for_in_statement"
                    | "switch_body"
                    | "catch_clause"
                    | "class"
                    | "class_static_block"
                    | "public_field_definition"
                    | "field_definition"
            )
        {
            let index = scopes.len();
            let var_scope = if function || kind == "class_static_block" {
                index
            } else {
                scopes[scope].var_scope
            };
            let this = match kind {
                "method_definition" | "public_field_definition" | "field_definition" => {
                    owner(&ancestors, node)
                }
                "arrow_function" => scopes[scope].this,
                _ if function => None,
                "class_static_block" => None,
                _ => scopes[scope].this,
            };
            scopes.push(Scope {
                parent: Some(scope),
                var_scope,
                this,
                function: if function {
                    node.id()
                } else {
                    scopes[scope].function
                },
                ..Scope::default()
            });
            scope = index;
            opened.insert(node.id(), index);
            if matches!(kind, "public_field_definition" | "field_definition") {
                fields.insert(node.id(), scope);
            }
            if function {
                let list = returns.entry(node.id()).or_default();
                if let Some(body) = node.child_by_field_name("body") {
                    if body.kind() != "statement_block" {
                        list.push((scope, Some(body)));
                    }
                }
            }
            if matches!(kind, "function_expression" | "generator_function" | "class") {
                if let Some(name) = node.child_by_field_name("name") {
                    mask(&mut scopes[scope], name, source);
                    if kind == "class" {
                        local_types.insert(&source[name.byte_range()]);
                        nested_types.insert(&source[name.byte_range()]);
                    }
                }
            }
            for field in ["parameters", "parameter"] {
                if let Some(pattern) = node.child_by_field_name(field) {
                    mask(&mut scopes[scope], pattern, source);
                    if function {
                        if field == "parameter" {
                            mark_parameter(&mut scopes[scope], pattern, source);
                            destructure(&mut scopes[scope], pattern, pattern, source);
                        } else {
                            for arg in pattern.named_children(&mut pattern.walk()) {
                                mark_parameter(&mut scopes[scope], arg, source);
                                let name = arg.child_by_field_name("pattern").unwrap_or(arg);
                                destructure(&mut scopes[scope], arg, name, source);
                            }
                        }
                    }
                }
            }
        }
        match kind {
            // The walker already records other module bindings. Conservatively
            // reject imports mentioning Map, including renamed imports.
            "import_statement" if scope == 0 && !map_import => {
                let clause = &source[node.byte_range()];
                map_import = clause.contains("Map")
                    && clause
                        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                        .any(|part| part == "Map");
            }
            "variable_declarator" => {
                let Some(&(parent, _)) = ancestors.last() else {
                    return Vec::new();
                };
                let var = parent.kind() == "variable_declaration";
                let target = if var { scopes[scope].var_scope } else { scope };
                if let Some(pattern) = node.child_by_field_name("name") {
                    destructure(&mut scopes[target], node, pattern, source);
                    if pattern.kind() == "identifier" {
                        if let Some(name) = source.get(pattern.byte_range()) {
                            let map = if scope == 0 && !map_import {
                                map_value(parent, node, source)
                            } else {
                                None
                            };
                            let binding =
                                map.unwrap_or_else(|| match initializer(parent, node, source) {
                                    Some(factory) => Binding::Factory(factory),
                                    None if var => Binding::Other,
                                    None => Binding::Declared(
                                        node,
                                        parent
                                            .child_by_field_name("kind")
                                            .is_some_and(|k| k.kind() == "let"),
                                    ),
                                });
                            scopes[target].bindings.insert(name, binding);
                        }
                    } else {
                        mask(&mut scopes[target], pattern, source);
                        if pattern.kind() == "object_pattern" {
                            if let Some(module) = dynamic_module(parent, node, source) {
                                for key in pattern.named_children(&mut pattern.walk()) {
                                    let (binding, default) = match key.kind() {
                                        "shorthand_property_identifier_pattern" => (key, false),
                                        "pair_pattern"
                                            if key.child_by_field_name("key").is_some_and(
                                                |k| &source[k.byte_range()] == "default",
                                            ) =>
                                        {
                                            let Some(value) = key
                                                .child_by_field_name("value")
                                                .filter(|v| v.kind() == "identifier")
                                            else {
                                                continue;
                                            };
                                            (value, true)
                                        }
                                        _ => continue,
                                    };
                                    scopes[target].dynamic.insert(
                                        &source[binding.byte_range()],
                                        (node.end_byte(), module, default),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            "for_in_statement" => {
                if let (Some(keyword), Some(left)) = (
                    node.child_by_field_name("kind"),
                    node.child_by_field_name("left"),
                ) {
                    let target = if keyword.kind() == "var" {
                        scopes[scope].var_scope
                    } else {
                        scope
                    };
                    mask(&mut scopes[target], left, source);
                    if left.kind() == "identifier"
                        && keyword.kind() != "var"
                        && node
                            .child_by_field_name("operator")
                            .is_some_and(|o| o.kind() == "of")
                        && !node
                            .children(&mut node.walk())
                            .any(|child| child.kind() == "await")
                    {
                        let name = &source[left.byte_range()];
                        scopes[target].bindings.insert(name, Binding::Element(node));
                        declare(&mut scopes[target], name, Decl::Element(node));
                    }
                } else if let Some(left) = node.child_by_field_name("left") {
                    evidence::record(&mut writes, scope, left, None, source);
                }
            }
            "assignment_expression" => {
                if let Some(left) = node.child_by_field_name("left") {
                    let right = node.child_by_field_name("right");
                    evidence::record(&mut writes, scope, left, right, source);
                }
            }
            "augmented_assignment_expression" => {
                if let Some(left) = node.child_by_field_name("left") {
                    evidence::record(&mut writes, scope, left, None, source);
                }
            }
            "update_expression" => {
                if let Some(target) = node.child_by_field_name("argument") {
                    evidence::record(&mut writes, scope, target, None, source);
                }
            }
            "type_parameter" | "type_alias_declaration" | "interface_declaration" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = &source[name_node.byte_range()];
                    local_types.insert(name);
                    let parameter = kind == "type_parameter";
                    if parameter || scope != 0 {
                        nested_types.insert(name);
                        let depth = if parameter { 2 } else { 1 };
                        if let Some(&(owner, _)) = ancestors.iter().nth_back(depth - 1) {
                            let target = (!parameter).then_some(node);
                            shape::type_uses(owner, name_node, target, source, &mut targets);
                        }
                    } else {
                        types.extend(shape::written_type(node, source));
                    }
                }
            }
            "nested_type_identifier" => {
                if let (Some(module), Some(name)) = (
                    node.child_by_field_name("module"),
                    node.child_by_field_name("name"),
                ) {
                    if module.kind() == "identifier" {
                        targets.push(Site::Qualified(name, module));
                    }
                }
            }
            // Functions of a namespace are nodes without its name.
            "internal_module" | "module" if scope == 0 => {
                if let Some(name) = node.child_by_field_name("name") {
                    let (start, end) = (node.start_position().row, node.end_position().row);
                    let name = &source[name.byte_range()];
                    spaces.push((name, start as u32 + 1, end as u32 + 1));
                }
            }
            "infer_type" => {
                let condition = ancestors.iter().rev();
                if let (Some(name), Some(&(owner, _))) = (
                    node.named_child(0),
                    condition
                        .clone()
                        .find(|(n, _)| n.kind() == "conditional_type"),
                ) {
                    nested_types.insert(&source[name.byte_range()]);
                    shape::type_uses(owner, name, None, source, &mut targets);
                }
            }
            "return_statement" => {
                if let Some(list) = returns.get_mut(&scopes[scope].function) {
                    list.push((scope, node.named_child(0)));
                }
            }
            "call_expression" | "new_expression" => {
                if let Some(function) = node.child_by_field_name("function") {
                    targets.push(Site::Call(scope, node, function));
                }
                if let Some(class) = node.child_by_field_name("constructor") {
                    if class.kind() == "identifier" {
                        targets.push(Site::Call(scope, node, class));
                    }
                }
                if let Some(list) = node.child_by_field_name("arguments") {
                    for argument in list.named_children(&mut list.walk()) {
                        if matches!(argument.kind(), "identifier" | "member_expression") {
                            targets.push(Site::Argument(scope, argument));
                        }
                    }
                }
                // x.run().then(...) still calls x.run directly. Never
                // attribute the outer .then call to x.
                let function = callee(node, true);
                if let Some((receiver, _)) = function.and_then(|n| member(n, true)) {
                    if receiver.kind() == "identifier" {
                        calls.push((scope, receiver, false));
                    }
                } else if let Some(id) = function.filter(|id| id.kind() == "identifier") {
                    calls.push((scope, id, true));
                }
            }
            _ => {}
        }
        // Leaves cannot introduce bindings, scopes or calls. Skip them
        // before asking the grammar to translate a symbol to its kind.
        if node.named_child_count() > 0 && cursor.goto_first_child() {
            ancestors.push((node, inherited));
            let first = cursor.node();
            if first.named_child_count() > 0 && first.is_named() {
                continue;
            }
            if let Some(scan) = &mut collections {
                scan.leaf(first, source);
            }
        } else {
            scope = inherited;
        }
        loop {
            while cursor.goto_next_sibling() {
                let next = cursor.node();
                if next.named_child_count() > 0 && next.is_named() {
                    continue 'walk;
                }
                if let Some(scan) = &mut collections {
                    scan.leaf(next, source);
                }
            }
            let Some((_, outer)) = ancestors.pop() else {
                break 'walk;
            };
            scope = outer;
            cursor.goto_parent();
        }
    }

    let builtin_map = !map_import && !scopes[0].bindings.contains_key("Map");
    if let Some(scan) = collections {
        *collection_calls = scan.finish(source);
    }
    let mut shapes = Shapes::new(source, &scopes, &writes, returns, fields, nested_types);
    let mut finder = Finder::new(root, source, &scopes, writes, local_types);
    // A site with several assignments needs one row for each of them.
    let mut declared = Vec::new();
    // Calls are in source order. Count each prefix once even on minified lines.
    let mut previous = (usize::MAX, 0usize, 0u32);
    let mut budget = MAX_OUTPUT_BYTES;
    let mut sites: Vec<_> = calls
        .into_iter()
        .filter_map(|(mut scope, receiver, bare)| {
            let name = source.get(receiver.byte_range())?;
            let binding = loop {
                if let Some(binding) = scopes[scope].bindings.get(name) {
                    break binding;
                }
                scope = scopes[scope].parent?;
            };
            let pos = receiver.start_position();
            let row = pos.row;
            let byte = receiver.start_byte();
            if previous.0 != row {
                previous = (row, byte.checked_sub(pos.column)?, 0);
            }
            let column = previous.2
                + crate::walkers::textutil::utf16_len(source.get(previous.1..byte)?) as u32;
            previous = (row, byte, column);
            if bare && matches!(binding, Binding::Parameter(_)) {
                budget = budget.checked_sub(name.len())?;
                parameters.push((row as u32 + 1, column, name.to_owned()));
                return None;
            }
            // A default import can itself receive the static method call.
            // "default" cannot be a bare JS factory identifier.
            if !bare {
                if let Some(&(ready, origin, true)) = scopes[scope].dynamic.get(name) {
                    if byte < ready {
                        return None;
                    }
                    let spec = origin.resolve(&scopes, scope)?;
                    budget = budget.checked_sub(name.len() + spec.len() + 7)?;
                    return Some((
                        row as u32 + 1,
                        column,
                        name.to_owned(),
                        "default".to_owned(),
                        false,
                        Some(spec.to_owned()),
                        None,
                    ));
                }
            }
            if bare {
                return None;
            }
            let Binding::Factory(factory) = binding else {
                for found in finder.receiver(scope, receiver, binding)? {
                    budget = budget.checked_sub(
                        name.len()
                            + found.callee.len()
                            + found.module.as_ref().map_or(0, String::len),
                    )?;
                    declared.push(row_of(row, column, name, found));
                }
                return None;
            };
            if receiver.start_byte() < factory.ready {
                return None;
            }
            if builtin_map && !factory.awaited {
                if let Some(map) = factory.callee.strip_suffix(".get") {
                    let mut lookup = scope;
                    loop {
                        if let Some(entry) = scopes[lookup].bindings.get(map) {
                            if let Binding::MapValue(ready, ty) = entry {
                                if *ready < factory.ready {
                                    budget = budget.checked_sub(name.len() + ty.len() + 4)?;
                                    return Some((
                                        row as u32 + 1,
                                        column,
                                        name.to_owned(),
                                        format!("new {ty}"),
                                        false,
                                        None,
                                        None,
                                    ));
                                }
                            }
                            break;
                        }
                        let Some(parent) = scopes[lookup].parent else {
                            break;
                        };
                        lookup = parent;
                    }
                }
            }
            let found = finder
                .parameter_result(scope, &factory.callee, factory.awaited)
                .or_else(|| bind(&scopes, scope, factory))?;
            budget = budget.checked_sub(
                name.len() + found.callee.len() + found.module.as_ref().map_or(0, String::len),
            )?;
            Some(row_of(row, column, name, found))
        })
        .collect();
    sites.append(&mut declared);
    for (name, text) in types {
        let Some(rest) = budget.checked_sub(name.len() + text.len()) else {
            break;
        };
        budget = rest;
        sites.push((0, 0, name.to_owned(), text, false, None, None));
    }
    sites.extend(spaces.into_iter().map(|(name, start, end)| {
        (
            0,
            start,
            name.to_owned(),
            String::new(),
            false,
            None,
            Some(end),
        )
    }));
    let nested = targets.iter().filter(|s| matches!(s, Site::Type(..)));
    let nested = nested.map(|s| s.node().start_byte()).collect();
    let found = uses::Uses::new(source, &scopes, &opened, nested).collect(root, &mut shapes);
    let mut at = Columns::new(source);
    for (node, kind, name, shape) in found {
        let Some(rest) = budget.checked_sub(name.len() + shape.len()) else {
            break;
        };
        budget = rest;
        let (line, column) = at.of(node);
        uses.push((line, column, name.to_owned(), kind, shape));
    }
    let mut previous = (usize::MAX, 0usize, 0u32);
    targets.sort_by_key(|site| site.node().start_byte());
    for site in targets {
        let Some((name, shape)) = shapes.site(&site) else {
            continue;
        };
        let (pos, byte) = (site.node().start_position(), site.node().start_byte());
        if previous.0 != pos.row || previous.1 > byte {
            previous = (pos.row, byte - pos.column, 0);
        }
        let column =
            previous.2 + crate::walkers::textutil::utf16_len(&source[previous.1..byte]) as u32;
        previous = (pos.row, byte, column);
        let Some(rest) = budget.checked_sub(name.len() + shape.len()) else {
            break;
        };
        budget = rest;
        if shape != shape::UNKNOWN {
            let kind = match &site {
                Site::Call(_, node, _) if node.kind() == "call_expression" => "calls",
                Site::Call(..) => "instantiates",
                _ => "references",
            };
            uses.push((
                pos.row as u32 + 1,
                column,
                name.clone(),
                kind,
                shape.clone(),
            ));
        }
        sites.push((pos.row as u32 + 1, column, name, shape, false, None, None));
    }
    sites
}

/// Lines and UTF-16 columns of nodes. Nodes in source order need one pass over a line.
struct Columns<'a> {
    source: &'a str,
    row: usize,
    byte: usize,
    column: u32,
}

impl<'a> Columns<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            row: usize::MAX,
            byte: 0,
            column: 0,
        }
    }

    fn of(&mut self, node: Node<'_>) -> (u32, u32) {
        let (pos, byte) = (node.start_position(), node.start_byte());
        if self.row != pos.row || self.byte > byte {
            (self.row, self.byte, self.column) = (pos.row, byte - pos.column, 0);
        }
        self.column += crate::walkers::textutil::utf16_len(&self.source[self.byte..byte]) as u32;
        self.byte = byte;
        (pos.row as u32 + 1, self.column)
    }
}

fn row_of(row: usize, column: u32, name: &str, found: Evidence) -> crate::walkers::FactorySite {
    (
        row as u32 + 1,
        column,
        name.to_owned(),
        found.callee,
        found.awaited,
        found.module,
        found.nested,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows for receivers, without shapes and type texts.
    fn receivers(rows: Vec<crate::walkers::FactorySite>) -> Vec<crate::walkers::FactorySite> {
        rows.into_iter()
            .filter(|site| site.0 != 0 && !site.3.starts_with('['))
            .collect()
    }

    fn collect(language: &str, source: &str) -> Vec<(u32, u32, String, String, bool)> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for(language).unwrap())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(
            !tree.root_node().has_error(),
            "{}",
            tree.root_node().to_sexp()
        );
        let rows = factories(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        receivers(rows)
            .into_iter()
            .map(|(l, c, r, f, a, _, _)| (l, c, r, f, a))
            .collect()
    }

    #[test]
    fn typed_map_values_respect_shadowing() {
        let source = r#"
            class Watcher { refresh() {} }
            const byId = new Map<string, Watcher>();
            function good() { const w = byId.get("a"); w?.refresh(); }
            function hidden(byId: any) { const w = byId.get("a"); w.refresh(); }
            const others = new Map<string, Watcher | Other>();
            const x = others.get("a"); x?.refresh();
        "#;
        let calls = collect("typescript", source);
        assert_eq!(calls.iter().filter(|c| c.3 == "new Watcher").count(), 1);
        for prefix in ["class Map<K,V> {} ", "import { Map } from './local'; "] {
            assert!(!collect("typescript", &format!("{prefix}{source}"))
                .iter()
                .any(|c| c.3 == "new Watcher"));
        }
    }

    #[test]
    fn nullable_constructor_rejects_shadowing_and_competing_types() {
        let source = r#"
        const a = flag ? new Service() : null; a?.run();
        const b = flag ? null : new Service(); b.run();
        const c = flag ? new Service() : new Other(); c.run();
        function f(Service: any) { const x = flag ? new Service() : null; x.run(); }
        { const a = null; a.run(); }
        "#;
        let sites = collect("typescript", source);
        assert_eq!(sites.len(), 2);
        assert_eq!(sites[0].2, "a");
        assert_eq!(sites[1].2, "b");
        assert!(sites.iter().all(|s| s.3 == "new Service"));
    }

    #[test]
    fn branch_assigned_factory_result_is_scoped() {
        let src = "let x: Awaited<ReturnType<typeof Store.open>>; x = await Store.open(); x.close(); { let x: Other; x.close(); }";
        assert_eq!(
            collect("typescript", src),
            vec![(
                1,
                src.find("x.close").unwrap() as u32,
                "x".into(),
                "Store.open".into(),
                true
            )]
        );
        for ty in [
            "ReturnType<typeof Store.open>",
            "Awaited<ReturnType<typeof Store.open>> | null",
            "Awaited<ReturnType<typeof ns.Store.open>>",
            "Awaited<ReturnType<typeof Store.open>[]>",
        ] {
            assert!(collect("typescript", &format!("let x: {ty}; x.close();")).is_empty());
        }
        assert!(collect(
            "typescript",
            "function f(Store: any) { let x: Awaited<ReturnType<typeof Store.open>>; x.close(); }"
        )
        .is_empty());
    }

    #[test]
    fn cursor_restores_sibling_scopes_and_discards_partial_walks() {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for("typescript").unwrap())
            .unwrap();
        let mut source = "function f(cb:()=>void) { const x=make();".to_owned();
        for _ in 0..1000 {
            source.push_str("{const x=other(); x.inner(); function cb(){} cb();} x.outer(); cb();");
        }
        source.push('}');
        let tree = parser.parse(&source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let mut parameters = Vec::new();
        let hits = receivers(factories(
            tree.root_node(),
            &source,
            &mut parameters,
            &mut Vec::new(),
            &mut Vec::new(),
        ));
        assert_eq!(parameters.len(), 1000);
        assert_eq!(hits.len(), 2000);
        assert!(hits
            .as_chunks::<2>()
            .0
            .iter()
            .all(|pair| pair[0].3 == "other" && pair[1].3 == "make"));
        let deep = format!(
            "class C {{ m=new Map(); run(){{ this.m.get(1); }} }} function f(cb:()=>void){{cb(); const x=make(); x.run(); {}0{};}}",
            "(".repeat(MAX_DEPTH + 1),
            ")".repeat(MAX_DEPTH + 1)
        );
        let tree = parser.parse(&deep, None).unwrap();
        assert!(!tree.root_node().has_error());
        parameters.clear();
        let mut collections = vec![(1, 0, "stale".to_owned())];
        assert!(factories(
            tree.root_node(),
            &deep,
            &mut parameters,
            &mut collections,
            &mut Vec::new()
        )
        .is_empty());
        assert!(collections.is_empty());
        assert!(parameters.is_empty());
    }

    #[test]
    fn parameter_calls_follow_closures_but_stop_at_inner_declarations() {
        for language in ["typescript", "javascript", "tsx"] {
            let source = "function f(cb){ '\u{1f600}'; (()=>cb())(); { cb(); function cb(){} } } cb(); const g=x=>x(); function h(log=()=>{}){log();} import('./a').then(({run})=>run());";
            let mut parser = tree_sitter::Parser::new();
            parser
                .set_language(&crate::walkers::langs::grammar_for(language).unwrap())
                .unwrap();
            let tree = parser.parse(source, None).unwrap();
            assert!(!tree.root_node().has_error());
            let mut parameters = Vec::new();
            factories(
                tree.root_node(),
                source,
                &mut parameters,
                &mut Vec::new(),
                &mut Vec::new(),
            );
            let column = |s: &str| source[..source.find(s).unwrap()].encode_utf16().count() as u32;
            assert_eq!(
                parameters,
                vec![
                    (1, column("cb()"), "cb".into()),
                    (1, column("x()"), "x".into()),
                    (1, column("log()"), "log".into())
                ]
            );
        }
    }

    #[test]
    fn typed_loader_preserves_default_and_respects_shadowing() {
        let source = r#"async function load(): Promise<typeof import('./store')> {
            try { return await import('./store'); } catch (err) { throw err; }
        }
        async function use(){
            const {default: Service}=await load();
            const x=Service.open(); x.flush();
        }
        async function masked(load:any){
            const {default: Service}=await load();
            const x=Service.open(); x.flush();
        }"#;
        let hits = collect("typescript", source);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].3, "default");
        assert_eq!(hits[1].3, "default.open");
        assert!(collect(
            "typescript",
            &source.replace(
                "return await import('./store')",
                "return await import('./other')"
            )
        )
        .is_empty());
    }

    #[test]
    fn dynamic_module_scope_and_masking() {
        let source = r#"async function use(){
            const {Store}=await import('./store');
            const x=Store.open(); x.flush?.();
            function masked(Store:any){const y=Store.open(); y.flush();}
        }"#;
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for("typescript").unwrap())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        let rows = factories(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let hits = receivers(rows);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].5.as_deref(), Some("./store"));
    }

    #[test]
    fn positions_and_factory_names() {
        let source = "async function f() {\nconst a = await Owner /* x */ .make(1), b = Service.open(), c = build();\n'😀'; a.run();\nb.run(); c.run();\n}";
        for language in ["javascript", "typescript", "tsx"] {
            assert_eq!(
                collect(language, source),
                vec![
                    (3, 6, "a".into(), "Owner.make".into(), true),
                    (4, 0, "b".into(), "Service.open".into(), false),
                    (4, 9, "c".into(), "build".into(), false),
                ]
            );
        }
    }

    #[test]
    fn shadowing_and_closures() {
        let source = r#"x.run();
const x = outer();
{ x.run(); let x; }
{ const x = inner(x.run()); x.run(); }
function f({item: x}) { x.run(); }
function g() { x.run(); if (ok) { var x; } }
try {} catch (x) { x.run(); }
for (const x of list) x.run();
const callback = () => x.run();
x.run();"#;
        for language in ["javascript", "typescript"] {
            let hits = collect(language, source);
            let names: Vec<_> = hits.iter().map(|h| (h.0, h.3.as_str())).collect();
            assert_eq!(names, [(4, "inner"), (9, "outer"), (10, "outer")]);
        }
        let typed = "const x: T = make<T>(); const f = (x: T) => x.run(); x.run();";
        assert!(collect("typescript", typed).is_empty());
    }

    #[test]
    fn class_method_can_call_its_own_factory() {
        let hits = collect(
            "typescript",
            "class A { async go(){const x=await this.open(); x.run();} }",
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].3, "this.open");
        assert!(hits[0].4);
    }

    #[test]
    fn skips_shadowed_factories_and_rebound_this() {
        let source = r#"
function create(): Client { return new Client(); }
function f(create: () => Wire) { const x=create(); x.send(); }
function g(Owner: Other) { const x=Owner.create(); x.send(); }
class A {
    open(): Client { return new Client(); }
    m() {
        const h={open():Wire {return new Wire()},go(){const x=this.open();x.send();}};
        const x: api.Client=this.open(); x.send();
    }
}"#;
        assert!(collect("typescript", source).is_empty());
    }

    #[test]
    fn keeps_only_inner_direct_call_in_chains() {
        let source = "const store = Owner.open(); store.close().catch(ignore);";
        assert_eq!(
            collect("typescript", source),
            vec![(1, 28, "store".into(), "Owner.open".into(), false)]
        );
    }

    #[test]
    fn excludes_indirect_calls_and_text() {
        let source = r#"const x = make();
// x.run()
"x.run()"; obj.x.run(); x.child.run(); x['run']();
var a = make(); a.run();
const b = ns.Owner.make(); b.run();
const c = make().open(); c.run();
const d = new Owner(); d.run();"#;
        for language in ["javascript", "typescript"] {
            assert!(collect(language, source).is_empty());
        }
    }
}
