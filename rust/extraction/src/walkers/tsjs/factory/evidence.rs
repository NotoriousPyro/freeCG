// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Receiver evidence from declared types and assignments. Nodes are inspected
//! only when a call uses the binding, so the shared walk stays cheap.
use super::{awaitable, bind, callee, literal_import, lookup, member, Binding, Factory, Scope};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, PartialEq)]
pub(super) struct Evidence {
    /// A factory name, or "type T" when the source declares the type itself.
    pub callee: String,
    pub awaited: bool,
    pub module: Option<String>,
    pub nested: Option<u32>,
}

impl Evidence {
    fn of_type(name: &str, module: Option<&str>) -> Self {
        Self {
            callee: format!("type {name}"),
            awaited: false,
            module: module.map(str::to_owned),
            nested: None,
        }
    }
}

/// Assignment to a plain identifier. Unknown right-hand sides, such as a
/// destructured value or an increment, are None and rule out any inference.
pub(super) type Write<'a> = (usize, &'a str, Option<Node<'a>>);

pub(super) fn record<'a>(
    writes: &mut Vec<Write<'a>>,
    scope: usize,
    target: Node<'a>,
    value: Option<Node<'a>>,
    source: &'a str,
) {
    if target.kind() == "identifier" {
        writes.push((scope, &source[target.byte_range()], value));
        return;
    }
    let mut pending = vec![target];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                writes.push((scope, &source[node.byte_range()], None))
            }
            "pair_pattern" => pending.extend(node.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => {
                pending.extend(node.child_by_field_name("left"))
            }
            "array_pattern"
            | "object_pattern"
            | "rest_pattern"
            | "parenthesized_expression"
            | "non_null_expression"
            | "as_expression"
            | "satisfies_expression" => pending.extend(node.named_children(&mut node.walk())),
            _ => (),
        }
    }
}

/// Body of the class whose instance `this` denotes at a node. Ordinary
/// functions, object literal methods, static members and initializers do not
/// qualify.
fn class_body(node: Node<'_>) -> Option<Node<'_>> {
    let mut at = node.parent()?;
    loop {
        match at.kind() {
            "method_definition" => {
                let body = at.parent()?;
                return (body.kind() == "class_body" && instance(at)).then_some(body);
            }
            "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "class_body" => return None,
            _ => at = at.parent()?,
        }
    }
}

fn instance(node: Node<'_>) -> bool {
    !node
        .children(&mut node.walk())
        .any(|c| c.kind() == "static")
}

fn annotation(node: Node<'_>) -> Option<Node<'_>> {
    let ty = node.child_by_field_name("type")?;
    (ty.kind() == "type_annotation" && !ty.has_error() && ty.named_child_count() == 1)
        .then(|| ty.named_child(0))?
}

/// The only alternative of a type apart from null and undefined, which have no
/// methods. Two or more other alternatives stay unresolved.
pub(super) fn concrete<'a>(ty: Node<'a>, source: &str) -> Option<Node<'a>> {
    let mut found = None;
    let mut pending = vec![ty];
    while let Some(node) = pending.pop() {
        if matches!(node.kind(), "union_type" | "parenthesized_type") {
            pending.extend(node.named_children(&mut node.walk()));
        } else if !matches!(&source[node.byte_range()], "null" | "undefined")
            && found.replace(node).is_some()
        {
            return None;
        }
    }
    found
}

/// A generic type with one argument.
pub(super) fn generic<'a, 's>(ty: Node<'a>, source: &'s str) -> Option<(&'s str, Node<'a>)> {
    if ty.kind() != "generic_type" {
        return None;
    }
    let args = ty.child_by_field_name("type_arguments")?;
    (args.named_child_count() == 1).then_some(())?;
    Some((
        &source[ty.child_by_field_name("name")?.byte_range()],
        args.named_child(0)?,
    ))
}

pub(super) struct Finder<'s, 'a> {
    pub root: Node<'a>,
    pub source: &'a str,
    pub scopes: &'s [Scope<'a>],
    pub writes: Vec<Write<'a>>,
    /// Type names that a file-level class or import lookup would confuse:
    /// type parameters, aliases, interfaces and nested classes.
    pub local_types: HashSet<&'a str>,
    grouped: Option<HashMap<&'a str, Vec<usize>>>,
    cache: HashMap<usize, Option<Vec<Evidence>>>,
}

impl<'s, 'a> Finder<'s, 'a> {
    pub(super) fn new(
        root: Node<'a>,
        source: &'a str,
        scopes: &'s [Scope<'a>],
        writes: Vec<Write<'a>>,
        local_types: HashSet<&'a str>,
    ) -> Self {
        Self {
            root,
            source,
            scopes,
            writes,
            local_types,
            grouped: None,
            cache: HashMap::new(),
        }
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        &self.source[node.byte_range()]
    }

    /// Whether a name can only mean the standard library's declaration.
    fn builtin(&self, name: &str) -> bool {
        !self.local_types.contains(name)
            && !self.scopes.iter().any(|s| s.bindings.contains_key(name))
            && !self
                .root
                .named_children(&mut self.root.walk())
                .filter(|n| n.kind() == "import_statement")
                .any(|n| {
                    self.text(n)
                        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                        .any(|word| word == name)
                })
    }

    fn named(&self, ty: Node<'a>) -> Option<Evidence> {
        let ty = concrete(ty, self.source)?;
        let name = self.text(ty);
        (ty.kind() == "type_identifier" && !self.local_types.contains(name))
            .then(|| Evidence::of_type(name, None))
    }

    /// InstanceType<typeof import('./module').Name>
    fn imported_instance(&self, ty: Node<'a>) -> Option<Evidence> {
        let (name, query) = generic(concrete(ty, self.source)?, self.source)?;
        if name != "InstanceType" || query.kind() != "type_query" || query.named_child_count() != 1
        {
            return None;
        }
        let (import, property) = member(query.named_child(0)?, false)?;
        let module = literal_import(import, self.source)?;
        self.builtin(name)
            .then(|| Evidence::of_type(self.text(property), Some(module)))
    }

    fn declared(&self, node: Node<'a>) -> Option<Evidence> {
        let ty = annotation(node)?;
        self.named(ty).or_else(|| self.imported_instance(ty))
    }

    /// The unique instance field or constructor parameter property behind
    /// this.name.
    fn field(&self, access: Node<'a>) -> Option<Node<'a>> {
        let (this, property) = member(access, false)?;
        if this.kind() != "this" {
            return None;
        }
        let name = self.text(property);
        let mut found = None;
        for item in class_body(access)?.named_children(&mut self.root.walk()) {
            let Some(key) = item.child_by_field_name("name").map(|n| self.text(n)) else {
                continue;
            };
            if key == name {
                if item.kind() != "public_field_definition"
                    || !instance(item)
                    || found.replace(item).is_some()
                {
                    return None;
                }
            } else if key == "constructor" && item.kind() == "method_definition" {
                let parameters = item.child_by_field_name("parameters")?;
                for parameter in parameters.named_children(&mut parameters.walk()) {
                    let property = parameter
                        .children(&mut parameter.walk())
                        .any(|c| matches!(c.kind(), "accessibility_modifier" | "readonly"));
                    if property
                        && parameter
                            .child_by_field_name("pattern")
                            .is_some_and(|p| self.text(p) == name)
                        && found.replace(parameter).is_some()
                    {
                        return None;
                    }
                }
            }
        }
        found
    }

    /// Element type of a Set field, iterated directly or through a copy.
    fn element(&self, statement: Node<'a>) -> Option<Evidence> {
        let mut right = statement.child_by_field_name("right")?;
        if right.kind() == "array" {
            let spread = right.named_child(0)?;
            if right.named_child_count() != 1
                || spread.kind() != "spread_element"
                || spread.named_child_count() != 1
            {
                return None;
            }
            right = spread.named_child(0)?;
        }
        let field = self.field(right)?;
        let element = if field.child_by_field_name("type").is_some() {
            let (name, element) = generic(annotation(field)?, self.source)?;
            (name == "Set").then_some(element)?
        } else {
            let value = field.child_by_field_name("value")?;
            if value.kind() != "new_expression"
                || self.text(value.child_by_field_name("constructor")?) != "Set"
            {
                return None;
            }
            let args = value.child_by_field_name("type_arguments")?;
            (args.named_child_count() == 1).then(|| args.named_child(0))??
        };
        let result = self.named(element)?;
        self.builtin("Set").then_some(result)
    }

    /// Declared result of a function-typed property on a parameter whose
    /// object type is written inline.
    pub(super) fn parameter_result(
        &self,
        scope: usize,
        callee: &str,
        awaited: bool,
    ) -> Option<Evidence> {
        let (owner, property) = callee.split_once('.')?;
        let (_, Binding::Parameter(Some(parameter))) = lookup(self.scopes, scope, owner)? else {
            return None;
        };
        let object = annotation(*parameter)?;
        if object.kind() != "object_type" {
            return None;
        }
        let mut found = None;
        for item in object.named_children(&mut object.walk()) {
            if item
                .child_by_field_name("name")
                .is_some_and(|n| self.text(n) == property)
                && found.replace(item).is_some()
            {
                return None;
            }
        }
        let item = found.filter(|n| n.kind() == "property_signature")?;
        let function = annotation(item)?;
        if function.kind() != "function_type" {
            return None;
        }
        let result = function.child_by_field_name("return_type")?;
        if !awaited {
            return self.named(result);
        }
        let (name, value) = generic(result, self.source)?;
        (name == "Promise" && self.builtin(name)).then(|| self.named(value))?
    }

    fn call(&self, scope: usize, value: Node<'a>) -> Option<Evidence> {
        let (call, awaited) = awaitable(value)?;
        let function = callee(call, false)?;
        let mut name = self.text(function).to_owned();
        if function.kind() != "identifier" {
            let (owner, property) = member(function, false)?;
            let property = self.text(property);
            match owner.kind() {
                "identifier" => {
                    name = format!("{}.{property}", self.text(owner));
                    if let Some(result) = self.parameter_result(scope, &name, awaited) {
                        return Some(result);
                    }
                }
                "this" => {
                    class_body(function)?;
                    name = format!("this.{property}");
                }
                // const mod = await import('./module'); mod.Class.create()
                _ => {
                    let (namespace, class) = member(owner, false)?;
                    let class = self.text(class);
                    if namespace.kind() != "identifier" || class == "this" {
                        return None;
                    }
                    let (_, Binding::Declared(decl, false)) =
                        lookup(self.scopes, scope, self.text(namespace))?
                    else {
                        return None;
                    };
                    if decl.end_byte() > value.start_byte()
                        || decl.child_by_field_name("type").is_some()
                    {
                        return None;
                    }
                    let (import, true) = awaitable(decl.child_by_field_name("value")?)? else {
                        return None;
                    };
                    return Some(Evidence {
                        callee: format!("{class}.{property}"),
                        awaited,
                        module: Some(literal_import(import, self.source)?.to_owned()),
                        nested: None,
                    });
                }
            }
        }
        let factory = Factory {
            ready: value.end_byte(),
            callee: name,
            awaited,
        };
        bind(self.scopes, scope, &factory)
    }

    /// Outer None means the value cannot be typed. Some(None) is a value
    /// without methods, which never supplies a call target.
    fn value(&self, scope: usize, node: Node<'a>) -> Option<Option<Evidence>> {
        let result = match node.kind() {
            "null" | "undefined" => return Some(None),
            "identifier" => match lookup(self.scopes, scope, self.text(node))?.1 {
                Binding::Declared(decl, _) | Binding::Parameter(Some(decl)) => {
                    self.declared(*decl)?
                }
                _ => return None,
            },
            "member_expression" => self.named(annotation(self.field(node)?)?)?,
            "await_expression" | "call_expression" => self.call(scope, node)?,
            _ => return None,
        };
        Some(Some(result))
    }

    fn assigned(&mut self, scope: usize, name: &str, evidence: &mut Vec<Evidence>) -> Option<()> {
        let writes = &self.writes;
        let grouped = self.grouped.get_or_insert_with(|| {
            let mut map: HashMap<&str, Vec<usize>> = HashMap::new();
            for (i, (_, name, _)) in writes.iter().enumerate() {
                map.entry(name).or_default().push(i);
            }
            map
        });
        for i in grouped.get(name).cloned().unwrap_or_default() {
            let (at, _, value) = self.writes[i];
            if lookup(self.scopes, at, name)?.0 != scope {
                continue;
            }
            if let Some(found) = self.value(at, value?)? {
                if !evidence.contains(&found) {
                    evidence.push(found);
                }
            }
        }
        Some(())
    }

    fn infer(&mut self, scope: usize, name: &str, binding: &Binding<'a>) -> Option<Vec<Evidence>> {
        let mut evidence = Vec::new();
        match *binding {
            Binding::Element(statement) => evidence.push(self.element(statement)?),
            Binding::Declared(decl, reassigned) => {
                if decl.child_by_field_name("type").is_some() {
                    // Plain annotations already reach the receiver scan.
                    return Some(vec![self.imported_instance(annotation(decl)?)?]);
                }
                match decl.child_by_field_name("value") {
                    Some(value) => evidence.extend(self.value(scope, value)?),
                    None if !reassigned => return None,
                    None => (),
                }
                if reassigned {
                    self.assigned(scope, name, &mut evidence)?;
                }
            }
            _ => return None,
        }
        (!evidence.is_empty()).then_some(evidence)
    }

    /// Every returned item must resolve to the same class.
    pub(super) fn receiver(
        &mut self,
        scope: usize,
        receiver: Node<'a>,
        binding: &Binding<'a>,
    ) -> Option<Vec<Evidence>> {
        let (node, ready) = match *binding {
            Binding::Declared(decl, _) => (decl, decl.end_byte()),
            Binding::Element(statement) => (
                statement,
                statement.child_by_field_name("right")?.end_byte(),
            ),
            _ => return None,
        };
        if receiver.start_byte() < ready {
            return None;
        }
        if !self.cache.contains_key(&node.id()) {
            let result = self.infer(scope, self.text(receiver), binding);
            self.cache.insert(node.id(), result);
        }
        let result = self.cache.get(&node.id())?.clone()?;
        // The resolver reads the class of this from the call's own method.
        if result.iter().any(|e| e.callee.starts_with("this."))
            && class_body(receiver)?.id() != class_body(node)?.id()
        {
            return None;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    fn collect(source: &str) -> Vec<(String, String, bool, Option<String>)> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for("typescript").unwrap())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error(), "{source}");
        super::super::factories(
            tree.root_node(),
            source,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .into_iter()
        .filter(|site| site.0 != 0 && !site.3.starts_with('['))
        .map(|(_, _, receiver, callee, awaited, module, _)| (receiver, callee, awaited, module))
        .collect()
    }

    fn row(
        name: &str,
        callee: &str,
        awaited: bool,
        module: Option<&str>,
    ) -> (String, String, bool, Option<String>) {
        (
            name.into(),
            callee.into(),
            awaited,
            module.map(str::to_owned),
        )
    }

    #[test]
    fn set_elements_require_a_typed_instance_field() {
        let sample = |field: &str, list: &str| {
            format!("class A {{ {field} m() {{ for (const s of {list}) {{ s.stop(); }} }} }}")
        };
        let good = [row("s", "type S", false, None)];
        for (field, list) in [
            ("private all = new Set<S>();", "[...this.all]"),
            ("all = new Set<S>();", "this.all"),
            ("all: Set<S> = new Set();", "this.all"),
            ("constructor(private all: Set<S>) {}", "this.all"),
        ] {
            assert_eq!(collect(&sample(field, list)), good, "{field}");
        }
        for (field, list) in [
            ("all = new Set<S | T>();", "this.all"),
            ("all = new Set<S[]>();", "this.all"),
            ("all = new Set();", "this.all"),
            ("all = new Bag<S>();", "this.all"),
            ("all: Set<T> | Set<S> = new Set<S>();", "this.all"),
            ("static all = new Set<S>();", "this.all"),
            ("get all(): Set<S> { return x; }", "this.all"),
            ("constructor(all: Set<S>) {}", "this.all"),
            ("all = new Set<S>();", "[...this.all, other]"),
            ("all = new Set<S>();", "this.other"),
            ("all = new Set<S>();", "all"),
        ] {
            assert!(collect(&sample(field, list)).is_empty(), "{field} {list}");
        }
        let source = sample("all = new Set<S>();", "this.all");
        for (from, to) in [
            ("class A", "import { Set } from './set'; class A"),
            ("class A", "class Set<T> {} class A"),
            ("class A", "class A<S>"),
            ("m()", "static m()"),
            ("m()", "m(){} n = { m()"),
            (" of ", " in "),
            ("s.stop()", "{ const s = other; s.stop(); }"),
            ("s.stop()", "((s: any) => s.stop())(1)"),
        ] {
            let mut changed = source.replace(from, to);
            if to.contains("n = {") {
                changed.push_str(" }");
            }
            assert!(collect(&changed).is_empty(), "{changed}");
        }
    }

    #[test]
    fn dynamic_module_namespace_keeps_its_specifier() {
        let source = "async function f(){ const mod = await import('./r'); const s = await mod.Store.open(); s.list(); }";
        assert_eq!(collect(source), [row("s", "Store.open", true, Some("./r"))]);
        for (from, to) in [
            ("const mod", "let mod"),
            ("const mod", "const mod: any"),
            ("'./r'", "name"),
            ("'./r'", "'package'"),
            ("mod.Store.open", "mod.a.Store.open"),
            ("await import", "import"),
            (
                "const s",
                "{ const mod = other; } const mod2 = 1; function g(mod: any) {} const s",
            ),
        ] {
            let changed = source.replace(from, to);
            assert_eq!(
                collect(&changed).is_empty(),
                !to.contains("mod2"),
                "{changed}"
            );
        }
        let masked = "async function f(){ const mod = await import('./r'); async function g(mod: any) { const s = await mod.Store.open(); s.list(); } }";
        assert!(collect(masked).is_empty());
    }

    #[test]
    fn parameter_function_types_supply_their_result() {
        let sample = |ty: &str| {
            format!("async function f(deps: {{ a: number; open: {ty} }}) {{ const s = await deps.open(); s.close(); }}")
        };
        for ty in [
            "() => Promise<Store>",
            "(x: string) => Promise<Store | null>",
        ] {
            assert_eq!(collect(&sample(ty)), [row("s", "type Store", false, None)]);
        }
        for ty in [
            "() => Promise<Store | Other>",
            "() => Store",
            "() => Promise<Store[]>",
            "() => Promise<ns.Store>",
            "<Store>() => Promise<Store>",
            "(() => Promise<Store>) | (() => Promise<Other>)",
            "() => Promise<Store>; open: () => Promise<Other>",
            "Opener",
        ] {
            assert!(collect(&sample(ty)).is_empty(), "{ty}");
        }
        let source = sample("() => Promise<Store>");
        for (from, to) in [
            ("async function", "type Promise<T> = T; async function"),
            (
                "const s",
                "const inner = (deps: any) => { const s = deps.open(); s.close(); }; const t",
            ),
            ("await deps", "deps"),
        ] {
            assert!(collect(&source.replace(from, to)).is_empty(), "{to}");
        }
    }

    #[test]
    fn every_assignment_to_a_variable_supplies_evidence() {
        let source = "class A { constructor(private cg: C | null) {} async m() { let cg = await this.open(); if (x) { cg = this.cg; } cg.run(); } }";
        assert_eq!(
            collect(source),
            [
                row("cg", "this.open", true, None),
                row("cg", "type C", false, None)
            ]
        );
        for change in [
            "cg = other;",
            "cg = new Other();",
            "[cg] = pair;",
            "({ cg } = pair);",
            "({ a: cg = 1 } = pair);",
            "(cg) = pair;",
            "cg ??= other;",
            "cg++;",
            "for (cg of list) {}",
            "const set = () => { cg = other; };",
        ] {
            assert!(
                collect(&source.replace("cg = this.cg;", change)).is_empty(),
                "{change}"
            );
        }
        // A separate variable of the same name does not affect this one.
        let other = source.replace("cg = this.cg;", "let cg; cg = other;");
        assert_eq!(collect(&other), [row("cg", "this.open", true, None)]);
        assert!(collect(&source.replace("private cg: C | null", "private cg: C | D")).is_empty());

        let source = "async function f() { let cg; if (x) cg = await open(); else cg = await S.make(); cg.run(); }";
        assert_eq!(
            collect(source),
            [
                row("cg", "open", true, None),
                row("cg", "S.make", true, None)
            ]
        );
        assert!(collect("function f() { let cg; cg.run(); let x = null; x.run(); }").is_empty());
        assert!(collect(&source.replace("let cg", "var cg")).is_empty());
    }

    #[test]
    fn this_in_a_nested_class_is_a_different_receiver() {
        let source = "class A { m() { let x = this.open(); class B { n() { x.run(); } } } }";
        assert!(collect(source).is_empty());
        assert_eq!(
            collect("class A { m() { let x = this.open(); const g = () => x.run(); } }").len(),
            1
        );
    }

    #[test]
    fn instance_type_of_an_import_names_its_module() {
        let source =
            "let h: InstanceType<typeof import('./t').Tool> | null = null; h = other; h.run();";
        assert_eq!(collect(source), [row("h", "type Tool", false, Some("./t"))]);
        for (from, to) in [
            ("| null", "| Other"),
            ("'./t'", "'package'"),
            (").Tool", ").ns.Tool"),
            ("let h", "type InstanceType<T> = T; let h"),
            ("let h", "import { InstanceType } from './x'; let h"),
            ("h.run()", "{ let h: any; h.run(); }"),
        ] {
            assert!(collect(&source.replacen(from, to, 1)).is_empty(), "{to}");
        }
    }

    #[test]
    fn alias_takes_the_declared_type_only() {
        let source = "let a: R | null = null; function f() { const r = a; r.go(); }";
        assert_eq!(collect(source), [row("r", "type R", false, None)]);
        assert_eq!(
            collect("function f(a: R) { const r = a; r.go(); }"),
            [row("r", "type R", false, None)]
        );
        for (from, to) in [
            ("R | null", "R | Q"),
            ("f()", "f(a: any)"),
            ("f()", "f<R>()"),
            ("const r", "type R = Q; const r"),
            ("const r", "class R {} const r"),
            ("const r = a", "let r = a; r = b"),
            ("a: R | null", "a"),
        ] {
            assert!(collect(&source.replacen(from, to, 1)).is_empty(), "{to}");
        }
    }
}
