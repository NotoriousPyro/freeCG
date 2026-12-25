// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Reads the facts of a Scala file. See `java::facts` for the tables and `java` for
//! what they are used for.
//!
//! An object is a type whose name ends with `$`, next to the class of its name. A case
//! class gets the `apply` that the compiler generates. Comprehensions become the calls
//! that they stand for.

use super::java::facts::{child, children, has, Builder, Import, Member, Op, Parameter, Type};
use crate::trees::Fields;
use tree_sitter::Node;

mod mend;
pub(crate) use mend::mend;

#[cfg(test)]
mod tests;

/// Signatures of the standard library that types often depend on, by hand.
pub(super) const LIBRARY: &str = include_str!("stdlib.txt");

struct Reader<'b, 's> {
    b: &'b mut Builder<'s>,
    package: String,
    /// Declared result of the enclosing method.
    result: usize,
    /// Rows for the `_` of the enclosing expression, the next one last.
    holes: Vec<usize>,
    /// Inside of `def this`, where `this(..)` is another constructor.
    making: bool,
}

pub(super) fn read<'s>(b: &mut Builder<'s>, root: Node<'_>) {
    b.exact = true;
    let mut reader = Reader {
        b,
        package: String::new(),
        result: 0,
        holes: Vec::new(),
        making: false,
    };
    reader.unit(&[root]);
}

fn plain(name: &str) -> &str {
    name.trim_matches('`')
}

fn field<'t>(node: Node<'t>, name: &'static str) -> Option<Node<'t>> {
    node.field(name)
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let found = node
        .children_by_field_name(name, &mut node.walk())
        .collect::<Vec<_>>();
    found.into_iter().filter(|n| n.is_named()).collect()
}

fn is_name(kind: &str) -> bool {
    matches!(kind, "identifier" | "operator_identifier")
}

fn is_type(kind: &str) -> bool {
    kind.ends_with("_type") || matches!(kind, "type_identifier" | "stable_type_identifier")
}

fn is_definition(kind: &str) -> bool {
    kind.ends_with("_definition")
        || kind.ends_with("_declaration")
        || matches!(kind, "package_clause" | "package_object")
}

/// Body of a class. The grammar can leave one that starts on its own line outside.
fn body_of(node: Node<'_>) -> Option<Node<'_>> {
    field(node, "body").or_else(|| {
        let next = node.next_named_sibling().filter(|n| n.kind() == "block")?;
        (next.start_position().row == node.end_position().row + 1).then_some(next)
    })
}

fn is_class(kind: &str) -> bool {
    matches!(
        kind,
        "class_definition" | "trait_definition" | "object_definition"
    )
}

/// Binding strength of an infix operator, from its first character.
fn strength(name: &str) -> u8 {
    if name.ends_with('=') && !matches!(name, "<=" | ">=" | "!=") && !name.starts_with('=') {
        return 0;
    }
    match name.chars().next().unwrap_or('a') {
        '|' => 2,
        '^' => 3,
        '&' => 4,
        '=' | '!' => 5,
        '<' | '>' => 6,
        ':' => 7,
        '+' | '-' => 8,
        '*' | '/' | '%' => 9,
        c if c.is_alphanumeric() || c == '_' || c == '`' || c == '$' => 1,
        _ => 10,
    }
}

impl<'s> Reader<'_, 's> {
    fn nested<T>(&mut self, scope: usize, run: impl FnOnce(&mut Reader<'_, 's>) -> T) -> T {
        let (package, result, making) = (self.package.clone(), self.result, self.making);
        let holes = std::mem::take(&mut self.holes);
        let value = self.b.within(scope, |b| {
            run(&mut Reader {
                b,
                package,
                result,
                holes: Vec::new(),
                making,
            })
        });
        self.holes = holes;
        value
    }

    fn block<T>(&mut self, run: impl FnOnce(&mut Reader<'_, 's>) -> T) -> T {
        self.nested(self.b.scope, run)
    }

    fn known(&mut self, name: &str) -> usize {
        self.b.named(name, vec![])
    }

    // Packages and imports

    fn unit(&mut self, nodes: &[Node<'_>]) {
        self.clauses_of(nodes);
        self.companions(None);
    }

    fn clauses_of(&mut self, nodes: &[Node<'_>]) {
        // The rest of a file can be in an error, also what a package clause is for.
        if let Some(at) = nodes.iter().position(|n| n.kind() == "ERROR") {
            let mut all = nodes[..at].to_vec();
            all.extend(children(nodes[at]));
            all.extend(&nodes[at + 1..]);
            return self.clauses_of(&all);
        }
        for (at, node) in nodes.iter().enumerate() {
            match node.kind() {
                "package_clause" => {
                    let name = field(*node, "name").map_or(String::new(), |n| self.dotted(n));
                    let body = field(*node, "body").map(children);
                    self.packaged(&name, |r| match &body {
                        Some(body) => r.unit(body),
                        None => r.unit(&nodes[at + 1..]),
                    });
                    if body.is_none() {
                        return;
                    }
                }
                "package_object" => {
                    let name = field(*node, "name")
                        .map_or("", |n| self.b.text(n))
                        .to_owned();
                    let body = field(*node, "body").map(children).unwrap_or_default();
                    self.packaged(plain(&name), |r| r.template(&body, None));
                }
                "compilation_unit" => self.unit(&children(*node)),
                // A member that lost its class is not one of the package.
                kind if kind.starts_with(['v', 'f'])
                    && node.parent().is_some_and(|n| n.is_error()) =>
                {
                    let scope = self.b.open();
                    self.nested(scope, |r| r.template(std::slice::from_ref(node), None));
                }
                _ => self.declarations(std::slice::from_ref(node), None),
            }
        }
    }

    /// Run in a package below the current one.
    fn packaged(&mut self, name: &str, run: impl FnOnce(&mut Reader<'_, 's>)) {
        let dot = if self.package.is_empty() { "" } else { "." };
        let package = format!("{}{dot}{name}", self.package);
        let scope = self.b.open();
        self.b.facts.scopes[scope].package = Some(package.clone());
        self.nested(scope, |r| {
            r.package = package;
            run(r);
        });
    }

    fn dotted(&self, node: Node<'_>) -> String {
        let text = self.b.text(node).split('.');
        text.map(|n| plain(n.trim())).collect::<Vec<_>>().join(".")
    }

    fn import(&mut self, node: Node<'_>) {
        let (mut path, mut first) = (Vec::new(), "");
        let mut selected: Vec<(String, String)> = Vec::new();
        for part in children(node) {
            let text = plain(self.b.text(part));
            match part.kind() {
                "namespace_wildcard" => selected.push((String::new(), String::new())),
                "namespace_selectors" => {
                    for item in children(part) {
                        let text = plain(self.b.text(item)).to_owned();
                        match item.kind() {
                            "namespace_wildcard" => selected.push((String::new(), String::new())),
                            kind if kind.ends_with("renamed_identifier") => {
                                selected.push(self.renamed(item));
                            }
                            _ => selected.push((text.clone(), text)),
                        }
                    }
                }
                kind if kind.ends_with("renamed_identifier") => selected.push(self.renamed(part)),
                "stable_identifier" => path.extend(self.dotted(part).split('.').map(str::to_owned)),
                _ => {
                    if path.is_empty() {
                        first = self.b.text(part);
                    }
                    path.push(text.to_owned());
                }
            }
        }
        if selected.is_empty() {
            let Some(last) = path.pop() else { return };
            selected.push((last.clone(), last));
        }
        let path = path.join(".");
        let path = path.strip_prefix("_root_.").unwrap_or(&path);
        let renamed = selected.iter().filter(|(from, to)| from != to);
        let renamed: Vec<_> = renamed.map(|(from, _)| from.clone()).collect();
        let mut at = vec![self.b.scope];
        let mut name = String::new();
        self.imports(node, path);
        for (from, to) in selected {
            let full = match (from.as_str(), path) {
                ("", _) => path.to_owned(),
                (_, "") => from.clone(),
                _ => format!("{path}.{from}"),
            };
            let named = if from.is_empty() {
                format!("{full}._")
            } else {
                full.clone()
            };
            if name.is_empty() {
                name = named;
            } else {
                let row = self.b.row(Op::Import, &named, vec![self.b.scope]);
                at.push(row);
            }
            // `X => _` hides a name.
            if to != "_" {
                let scope = self.b.scope;
                let hidden = if to.is_empty() {
                    renamed.clone()
                } else {
                    vec![]
                };
                self.b.facts.scopes[scope].imports.push(Import {
                    name: to,
                    path: full,
                    hidden,
                    ..Import::default()
                });
            }
        }
        let row = self.b.row(Op::Import, &name, at);
        self.b.site(node, "import", first, row);
    }

    /// Enter all names of an import. The last one can mean a class and its object.
    fn imports(&mut self, node: Node<'_>, path: &str) {
        let mut full = String::new();
        for part in children(node) {
            let selected = part.kind() == "namespace_selectors";
            let items = if selected {
                children(part)
            } else {
                Self::names(part)
            };
            for item in items {
                let name = field(item, "name").unwrap_or(item);
                let text = plain(self.b.text(name));
                if name.kind().ends_with("wildcard") || matches!(text, "_root_" | "given") {
                    continue;
                }
                let own = if selected {
                    format!("{path}.{text}")
                } else {
                    let dot = if full.is_empty() { "" } else { "." };
                    full.push_str(dot);
                    full.push_str(text);
                    full.clone()
                };
                let text = self.b.text(name);
                let row = self.b.row(Op::Import, &own, vec![self.b.scope]);
                let last = selected || own.len() > path.len();
                if last {
                    self.b.site(name, "type", text, row);
                }
                let mut at = vec![self.b.scope, row];
                at.extend((!last).then_some(0));
                let object = self.b.row(Op::Object, plain(text), at);
                self.b.site(name, "type", text, object);
            }
        }
    }

    fn renamed(&self, node: Node<'_>) -> (String, String) {
        let text = |name| {
            field(node, name)
                .map_or("_", |n| plain(self.b.text(n)))
                .to_owned()
        };
        (text("name"), text("alias"))
    }

    // Types

    fn ty(&mut self, node: Node<'_>) -> usize {
        match node.kind() {
            "type_identifier" | "identifier" | "operator_identifier" => {
                let text = self.b.text(node);
                let row = self.b.row(Op::Type, plain(text), vec![self.b.scope]);
                self.b.site(node, "type", text, row);
                row
            }
            "stable_type_identifier" | "stable_identifier" => {
                let row = self.path_type(node, vec![]);
                if let Some(last) = children(node).last() {
                    self.b.site(*last, "type", self.b.text(*last), row);
                }
                row
            }
            "generic_type" => {
                let arguments = field(node, "type_arguments").map_or(vec![], |n| self.types(n));
                let Some(base) = field(node, "type") else {
                    return 0;
                };
                if base.kind() == "stable_type_identifier" {
                    let row = self.path_type(base, arguments);
                    if let Some(last) = children(base).last() {
                        self.b.site(*last, "type", self.b.text(*last), row);
                    }
                    return row;
                }
                if base.kind() != "type_identifier" {
                    return self.ty(base);
                }
                let text = self.b.text(base);
                let mut at = vec![self.b.scope];
                at.extend(arguments);
                let row = self.b.row(Op::Type, plain(text), at);
                self.b.site(base, "type", text, row);
                row
            }
            "projected_type" => {
                let owner = field(node, "type").map_or(0, |n| self.ty(n));
                let Some(name) = field(node, "selector") else {
                    return 0;
                };
                let text = self.b.text(name);
                let row = self.b.row(Op::Member, plain(text), vec![owner]);
                self.b.site(name, "type", text, row);
                row
            }
            "function_type" => {
                let result = field(node, "return_type").map_or(0, |n| self.ty(n));
                let mut at = vec![0, result];
                if let Some(list) = field(node, "parameter_types") {
                    at.extend(self.types(list));
                }
                self.b.row(Op::Function, "", at)
            }
            "tuple_type" => {
                let types = self.types(node);
                match types[..] {
                    [only] => only,
                    _ => self.tuple(types),
                }
            }
            "compound_type" => {
                let parts = children(node).into_iter().filter(|n| is_type(n.kind()));
                let parts: Vec<_> = parts.map(|n| self.ty(n)).collect();
                match parts[..] {
                    [only] => only,
                    _ => self.b.row(Op::All, "", parts),
                }
            }
            "infix_type" => {
                let left = field(node, "left").map_or(0, |n| self.ty(n));
                let right = field(node, "right").map_or(0, |n| self.ty(n));
                let Some(name) = field(node, "operator") else {
                    return 0;
                };
                let text = self.b.text(name);
                let row = self
                    .b
                    .row(Op::Type, plain(text), vec![self.b.scope, left, right]);
                self.b.site(name, "type", text, row);
                row
            }
            "singleton_type" => {
                let value = children(node).into_iter().next();
                value.map_or(0, |n| self.path(n))
            }
            "lazy_parameter_type"
            | "repeated_parameter_type"
            | "annotated_type"
            | "existential_type" => {
                let inner = field(node, "type");
                let inner =
                    inner.or_else(|| children(node).into_iter().find(|n| is_type(n.kind())));
                inner.map_or(0, |n| self.ty(n))
            }
            _ => {
                for part in children(node) {
                    if is_type(part.kind()) {
                        self.ty(part);
                    }
                }
                0
            }
        }
    }

    fn types(&mut self, node: Node<'_>) -> Vec<usize> {
        children(node).into_iter().map(|n| self.ty(n)).collect()
    }

    fn tuple(&mut self, parts: Vec<usize>) -> usize {
        self.b.named(&format!("scala.Tuple{}", parts.len()), parts)
    }

    /// `a.b.C`, where `a` can also be a value.
    fn path_type(&mut self, node: Node<'_>, arguments: Vec<usize>) -> usize {
        self.prefixes(node);
        let text = self.dotted(node);
        let mut names = text.split('.');
        let first = names.next().unwrap_or_default().to_owned();
        if matches!(first.as_str(), "this" | "super") || self.b.env.iter().any(|l| l.0 == first) {
            let mut row = match first.as_str() {
                "this" => self.b.row(Op::This, "", vec![self.b.scope]),
                "super" => self.b.row(Op::Super, "", vec![self.b.scope]),
                _ => self.b.value(&first),
            };
            let mut names = names.peekable();
            while let Some(name) = names.next() {
                row = match names.peek() {
                    Some(_) => self.b.row(Op::Field, name, vec![row, self.b.scope]),
                    None => self.b.row(Op::Member, name, vec![row]),
                };
            }
            return row;
        }
        let mut at = vec![self.b.scope];
        at.extend(arguments);
        self.b.row(Op::Type, &text, at)
    }

    /// Enter the names in front of the last one of a path, as objects.
    fn prefixes(&mut self, node: Node<'_>) {
        let names = Self::names(node);
        let Some((_, names)) = names.split_last() else {
            return;
        };
        self.steps(names);
    }

    /// Enter the names of a path as values. Returns the row of the last one.
    fn steps(&mut self, names: &[Node<'_>]) -> usize {
        let mut row = 0;
        for (at, name) in names.iter().enumerate() {
            let text = plain(self.b.text(*name));
            if text == "type" {
                continue;
            }
            row = match (at, text) {
                (_, "this") => self.b.row(Op::This, "", vec![self.b.scope]),
                (_, "super") => self.b.row(Op::Super, "", vec![self.b.scope]),
                (0, _) => {
                    let row = self.b.value(text);
                    self.used(*name, row);
                    row
                }
                _ => {
                    let row = self.b.row(Op::Field, text, vec![row, self.b.scope]);
                    self.b.site(*name, "type", self.b.text(*name), row);
                    self.b.site(*name, "read", self.b.text(*name), row);
                    row
                }
            };
        }
        row
    }

    /// The single names of a path.
    fn names(node: Node<'_>) -> Vec<Node<'_>> {
        match children(node) {
            parts if parts.is_empty() => vec![node],
            parts => parts.into_iter().flat_map(Self::names).collect(),
        }
    }

    /// Value that a path names.
    fn path(&mut self, node: Node<'_>) -> usize {
        let text = self.dotted(node);
        let mut row = 0;
        for (at, name) in text.split('.').enumerate() {
            row = match (at, name) {
                (_, "this") => self.b.row(Op::This, "", vec![self.b.scope]),
                (_, "type") => row,
                (0, _) => self.b.value(name),
                _ => self.b.row(Op::Field, name, vec![row, self.b.scope]),
            };
        }
        row
    }

    fn generics(&mut self, node: Node<'_>) {
        let mut list = children(node).into_iter();
        if let Some(list) = list.find(|n| n.kind() == "type_parameters") {
            self.generic(list);
        }
    }

    fn generic(&mut self, node: Node<'_>) {
        let scope = self.b.scope;
        for part in children(node) {
            match part.kind() {
                "identifier" | "type_identifier" => {
                    let name = plain(self.b.text(part)).to_owned();
                    self.b.facts.scopes[scope].generics.push((name, vec![]));
                }
                "upper_bound" => {
                    let bound = field(part, "type").map_or(0, |n| self.ty(n));
                    if let Some(last) = self.b.facts.scopes[scope].generics.last_mut() {
                        last.1.push(bound);
                    }
                }
                "context_bound" | "view_bound" | "lower_bound" => {
                    if let Some(bound) = field(part, "type") {
                        self.ty(bound);
                    }
                }
                kind if kind.ends_with("type_parameter") => self.generic(part),
                _ => {}
            }
        }
    }

    // Declarations

    fn marks(&mut self, node: Node<'_>) -> Vec<String> {
        let mut marks = Vec::new();
        for part in children(node) {
            match part.kind() {
                "annotation" => {
                    if let Some(name) = field(part, "name") {
                        let row = self.ty(name);
                        self.b.site(part, "mark", self.b.last(name), row);
                    }
                    for list in fields(part, "arguments") {
                        self.all(list);
                    }
                }
                "modifiers" => {
                    let words = self.b.text(part).split_whitespace();
                    marks.extend(
                        words
                            .map(|w| w.split('[').next().unwrap_or(w))
                            .zip(self.b.text(part).split_whitespace())
                            .filter_map(|(word, whole)| {
                                // `private[package]` is visible elsewhere.
                                let open = whole.contains('[') && !whole.contains("[this]");
                                (!open).then(|| word.to_owned())
                            }),
                    );
                }
                _ => {}
            }
        }
        for word in ["case", "implicit"] {
            if has(node, word) && !marks.iter().any(|m| m == word) {
                marks.push(word.into());
            }
        }
        marks
    }

    /// Statements of a file, a class or an object.
    fn template(&mut self, nodes: &[Node<'_>], owner: Option<usize>) {
        self.declarations(nodes, owner);
        // Classes with equal names in one place are a class and its object.
        self.companions(owner);
    }

    fn declarations(&mut self, nodes: &[Node<'_>], owner: Option<usize>) {
        let body = |n: &Node<'_>| {
            let class = n.prev_named_sibling().filter(|p| is_class(p.kind()));
            class.is_some_and(|p| body_of(p) == Some(*n))
        };
        for node in nodes {
            match node.kind() {
                "block" if body(node) => {}
                "import_declaration" | "export_declaration" => self.import(*node),
                "class_definition" | "trait_definition" | "object_definition"
                | "enum_definition" => self.class(*node),
                "enum_case_definitions" => self.cases(*node, owner),
                "function_definition" | "function_declaration" => self.function(*node, owner),
                "val_definition" | "var_definition" | "val_declaration" | "var_declaration" => {
                    self.variable(*node, owner);
                }
                "type_definition" => self.alias(*node),
                "package_clause" | "package_object" => self.unit(std::slice::from_ref(node)),
                "given_definition" | "extension_definition" => self.contextual(*node),
                "self_type" => {}
                "ERROR" => self.declarations(&children(*node), owner),
                _ => {
                    self.block(|r| r.whole(*node, 0));
                }
            }
        }
    }

    /// Code in a `given` or in the methods of an `extension`. Uses do not find them.
    fn contextual(&mut self, node: Node<'_>) {
        let scope = self.b.open();
        self.nested(scope, |r| {
            r.generics(node);
            for part in children(node) {
                match part.kind() {
                    "parameters" => {
                        for part in children(part) {
                            let parameter = r.parameter(part).0;
                            r.b.local(&parameter.name, parameter.ty);
                        }
                    }
                    "type_parameters" => {}
                    "template_body" | "with_template_body" => r.template(&children(part), None),
                    "function_definition" | "function_declaration" => r.function(part, None),
                    _ => {
                        r.block(|r| r.whole(part, 0));
                    }
                }
            }
        });
    }

    fn alias(&mut self, node: Node<'_>) {
        let Some(name) = field(node, "name") else {
            return;
        };
        let header = self.b.open();
        let target = field(node, "type");
        let supers = self.nested(header, |r| {
            r.generics(node);
            match target {
                Some(ty) => vec![r.ty(ty)],
                None => {
                    let bounds = fields(node, "bound").into_iter();
                    let bounds = bounds.filter(|n| n.kind() == "upper_bound");
                    let bounds = bounds.filter_map(|n| field(n, "type"));
                    bounds.map(|n| r.ty(n)).collect()
                }
            }
        });
        self.marks(node);
        let ty = Type {
            name: plain(self.b.text(name)).to_owned(),
            // A type without a value is only known in subclasses.
            kind: if target.is_some() { "alias" } else { "open" }.into(),
            place: self.b.declared(node, Some(name)),
            supers,
            ..Type::default()
        };
        self.b.define(ty, header);
    }

    fn class(&mut self, node: Node<'_>) {
        let marks = self.marks(node);
        let Some(name) = field(node, "name") else {
            return;
        };
        let mut text = plain(self.b.text(name)).to_owned();
        let kind = match node.kind() {
            "trait_definition" => "trait",
            "object_definition" => "object",
            _ => "class",
        };
        if kind == "object" {
            text.push('$');
        }
        let place = self.b.declared(node, Some(name));
        self.body(node, text, kind, place, marks);
    }

    /// Header and body of a class. Returns its number.
    fn body(
        &mut self,
        node: Node<'_>,
        name: String,
        kind: &str,
        place: (u64, u64),
        marks: Vec<String>,
    ) -> usize {
        let header = self.b.open();
        let extends = child(node, "extends_clause");
        let supers = self.nested(header, |r| {
            r.generics(node);
            let types = extends.map(|n| fields(n, "type")).unwrap_or_default();
            let types = types.into_iter().filter(|n| n.is_named());
            types.map(|n| r.supertype(n)).collect::<Vec<_>>()
        });
        let base = supers.first().copied().unwrap_or_default();
        let ty = Type {
            name: name.clone(),
            kind: kind.to_owned(),
            place,
            supers,
            marks: marks.clone(),
            ..Type::default()
        };
        let (number, scope) = self.b.define(ty, header);
        self.nested(scope, |r| {
            r.result = 0;
            if kind == "class" {
                r.primary(node, &name, number, marks.iter().any(|m| m == "case"));
            }
            if let Some(extends) = extends {
                let lists: Vec<_> = fields(extends, "arguments");
                if !lists.is_empty() {
                    r.create(base, &lists, 0);
                }
            }
            if let Some(body) = body_of(node) {
                r.contents(body, number, scope);
            }
        });
        number
    }

    fn supertype(&mut self, node: Node<'_>) -> usize {
        let row = self.ty(node);
        let base = if node.kind() == "generic_type" {
            field(node, "type")
        } else {
            Some(node)
        };
        if let Some(last) = base.filter(|n| n.kind() == "stable_type_identifier") {
            let text = self.b.last(last);
            self.b.site(node, "type", text, row);
        }
        row
    }

    fn contents(&mut self, body: Node<'_>, number: usize, scope: usize) {
        let list = children(body);
        let own = list.iter().find(|n| n.kind() == "self_type");
        if let Some(own) = own {
            let parts = children(*own);
            let this = self.b.row(Op::This, "", vec![scope]);
            if let Some(ty) = parts.iter().find(|n| is_type(n.kind())) {
                let ty = self.ty(*ty);
                let more = self.b.row(Op::Member, "", vec![ty, scope]);
                self.b.facts.scopes[scope].receiver = more;
            }
            if let Some(name) = parts.first().filter(|n| n.kind() == "identifier") {
                let name = plain(self.b.text(*name)).to_owned();
                if name != "this" && name != "_" {
                    self.b.local(&name, this);
                }
            }
        }
        self.template(&list, Some(number));
    }

    fn primary(&mut self, node: Node<'_>, name: &str, owner: usize, case: bool) {
        let scope = self.b.scope;
        let mut marks = Vec::new();
        let mut lists = Vec::new();
        for list in fields(node, "class_parameters") {
            let given = has(list, "implicit") || has(list, "using");
            let mut parameters = Vec::new();
            for parameter in children(list) {
                let Some(name) = field(parameter, "name") else {
                    continue;
                };
                let own = self.marks(parameter);
                let (parameter_row, repeated) = self.parameter(parameter);
                if repeated {
                    marks.push("variadic".to_owned());
                }
                let public =
                    has(parameter, "val") || has(parameter, "var") || case && lists.is_empty();
                let mut own_marks = own;
                if !public {
                    own_marks.push("private".into());
                }
                let member = Member {
                    name: plain(self.b.text(name)).to_owned(),
                    kind: "field".into(),
                    place: self.b.place(parameter),
                    scope,
                    result: if repeated {
                        self.sequence(parameter_row.ty)
                    } else {
                        parameter_row.ty
                    },
                    marks: own_marks,
                    ..Member::default()
                };
                self.b.declare(member, Some(owner));
                parameters.push(Parameter {
                    optional: parameter_row.optional || given,
                    ..parameter_row
                });
            }
            lists.push(parameters);
        }
        let mut lists = lists.into_iter();
        let member = Member {
            name: name.to_owned(),
            kind: "new".into(),
            scope,
            parameters: lists.next().unwrap_or_default(),
            more: lists.collect(),
            marks,
            ..Member::default()
        };
        self.b.declare(member, Some(owner));
    }

    /// Add the generated `apply` of case classes to their objects.
    fn companions(&mut self, owner: Option<usize>) {
        let list = match owner {
            Some(owner) => self.b.facts.types[owner].types.clone(),
            None => self.b.facts.scopes[self.b.scope].types.clone(),
        };
        for number in list.iter().copied() {
            let class = self.b.facts.types[number].clone();
            if class.kind != "class" || !class.marks.iter().any(|m| m == "case") {
                continue;
            }
            let name = format!("{}$", class.name);
            let object = list
                .iter()
                .copied()
                .find(|&t| self.b.facts.types[t].name == name);
            let object = object.unwrap_or_else(|| {
                let header = self.b.open();
                let ty = Type {
                    name: name.clone(),
                    kind: "object".into(),
                    place: class.place,
                    ..Type::default()
                };
                self.b.define(ty, header).0
            });
            let made =
                |b: &Builder<'_>, m: usize| b.facts.members[m].marks.iter().any(|m| m == "made");
            if self.b.facts.types[object]
                .members
                .iter()
                .any(|&m| made(self.b, m))
            {
                continue;
            }
            let new = class.members.iter().map(|&m| &self.b.facts.members[m]);
            let Some(new) = new.into_iter().find(|m| m.kind == "new").cloned() else {
                continue;
            };
            let generics = self.b.facts.scopes[class.scope].generics.clone();
            let arguments: Vec<_> = generics
                .iter()
                .map(|(name, _)| self.b.row(Op::Type, name, vec![class.scope]))
                .collect();
            let mut at = vec![class.scope];
            at.extend(arguments);
            let result = self.b.row(Op::Type, &class.name, at);
            let mut marks = new.marks.clone();
            marks.push("made".into());
            let member = Member {
                name: "apply".into(),
                kind: "method".into(),
                place: class.place,
                // Its type parameters are those of the class.
                scope: class.scope,
                result,
                marks,
                ..new
            };
            self.b.declare(member, Some(object));
        }
    }

    /// Cases of an `enum` in Scala 3.
    fn cases(&mut self, node: Node<'_>, owner: Option<usize>) {
        for case in children(node) {
            let Some(name) = field(case, "name") else {
                continue;
            };
            if case.kind() == "full_enum_case" {
                let text = plain(self.b.text(name)).to_owned();
                let place = self.b.declared(case, Some(name));
                let number = self.body(case, text, "class", place, vec!["case".into()]);
                if let Some(owner) = owner {
                    let own = self.b.facts.types[owner].name.clone();
                    let base = self.b.row(Op::Type, &own, vec![self.b.scope]);
                    self.b.facts.types[number].supers.push(base);
                }
            }
        }
    }

    /// A parameter, and whether it takes several arguments.
    fn parameter(&mut self, node: Node<'_>) -> (Parameter, bool) {
        let name = field(node, "name")
            .map_or("", |n| plain(self.b.text(n)))
            .to_owned();
        let declared = field(node, "type");
        let repeated = declared.is_some_and(|n| n.kind() == "repeated_parameter_type");
        let mut ty = declared.map_or(0, |n| self.ty(n));
        if repeated {
            ty = self.b.row(Op::Array, "", vec![ty]);
        }
        let value = field(node, "default_value");
        if let Some(value) = value {
            self.block(|r| r.whole(value, ty));
        }
        let optional = value.is_some();
        (Parameter { name, ty, optional }, repeated)
    }

    fn function(&mut self, node: Node<'_>, owner: Option<usize>) {
        let mut marks = self.marks(node);
        let Some(name) = field(node, "name") else {
            return;
        };
        let text = plain(self.b.text(name)).to_owned();
        let body = field(node, "body");
        if body.is_none() {
            marks.push("abstract".into());
        }
        let scope = self.b.open();
        let inferred = self.b.reserve();
        let mut member = Member {
            name: text,
            kind: "method".into(),
            place: self.b.declared(node, Some(name)),
            scope,
            ..Member::default()
        };
        if self.b.text(name) == "this" {
            member.kind = "new".into();
            member.name = owner.map_or(String::new(), |o| self.b.facts.types[o].name.clone());
        }
        self.nested(scope, |r| {
            r.making = member.kind == "new";
            r.generics(node);
            let mut lists = Vec::new();
            for list in fields(node, "parameters")
                .into_iter()
                .filter(|n| n.kind() == "parameters")
            {
                let given = has(list, "implicit") || has(list, "using");
                let mut parameters = Vec::new();
                for part in children(list) {
                    let (mut parameter, repeated) = r.parameter(part);
                    if repeated {
                        marks.push("variadic".into());
                    }
                    let own = if repeated {
                        r.sequence(parameter.ty)
                    } else {
                        parameter.ty
                    };
                    r.b.local(&parameter.name, own);
                    parameter.optional |= given;
                    parameters.push(parameter);
                }
                if given && lists.is_empty() {
                    marks.push("bare".into());
                }
                lists.push(parameters);
            }
            if lists.is_empty() {
                marks.push("bare".into());
            }
            let mut lists = lists.into_iter();
            member.parameters = lists.next().unwrap_or_default();
            member.more = lists.collect();
            let declared = field(node, "return_type").map(|n| r.ty(n));
            // `def f() { .. }` has no result.
            let procedure = declared.is_none() && !has(node, "=");
            let unit = r.known("scala.Unit");
            member.result = declared.unwrap_or(if procedure { unit } else { inferred });
            r.result = declared.unwrap_or(0);
            if let Some(body) = body {
                let value = r.whole(body, declared.unwrap_or(0));
                r.b.fill(inferred, Op::Either, "", vec![value]);
            }
        });
        member.marks = marks;
        self.b.declare(member, owner);
    }

    /// What a repeated parameter is inside of the method.
    fn sequence(&mut self, array: usize) -> usize {
        let element = self.b.facts.rows[array].at[0];
        self.b
            .named("scala.collection.immutable.Seq", vec![element])
    }

    /// `val` and `var`, as members of a class or as local names.
    fn variable(&mut self, node: Node<'_>, owner: Option<usize>) {
        let marks = self.marks(node);
        let declared = field(node, "type").map_or(0, |n| self.ty(n));
        let value = field(node, "value");
        let local = self.b.facts.scopes[self.b.scope].owner == 0
            && self.b.facts.scopes[self.b.scope].package.is_none();
        let inferred = value.map_or(0, |n| self.block(|r| r.argument(n, declared)));
        let row = if declared != 0 { declared } else { inferred };
        let Some(pattern) = field(node, "pattern").or(field(node, "name")) else {
            return;
        };
        let names = match pattern.kind() {
            "identifiers" => children(pattern).into_iter().map(|n| (n, row)).collect(),
            kind if is_name(kind) => vec![(pattern, row)],
            _ => {
                let from = self.b.env.len();
                self.pattern(pattern, row);
                if local {
                    return;
                }
                let found = self.b.env.split_off(from);
                for (name, _, row) in found {
                    let member = Member {
                        name,
                        kind: "field".into(),
                        place: self.b.place(node),
                        scope: self.b.scope,
                        result: row,
                        marks: marks.clone(),
                        ..Member::default()
                    };
                    self.b.declare(member, owner);
                }
                return;
            }
        };
        for (name, row) in names {
            let text = plain(self.b.text(name)).to_owned();
            if local {
                self.b.local(&text, row);
                continue;
            }
            let member = Member {
                name: text,
                kind: "field".into(),
                place: self.b.declared(node, Some(name)),
                scope: self.b.scope,
                result: row,
                marks: marks.clone(),
                ..Member::default()
            };
            self.b.declare(member, owner);
        }
    }

    // Statements and expressions

    /// Read all parts. The value of the last one is returned.
    fn all(&mut self, node: Node<'_>) -> usize {
        let mut last = 0;
        for part in children(node) {
            last = self.whole(part, 0);
        }
        last
    }

    /// Statements of a block and its value.
    fn statements(&mut self, nodes: &[Node<'_>], expected: usize) -> usize {
        // `{ x => a; b }` is one function.
        if let Some((first, rest)) = nodes.split_first() {
            if first.kind() == "lambda_expression" {
                return self.lambda(*first, rest, expected);
            }
        }
        let run = |r: &mut Reader<'_, 's>| {
            let mut value = r.known("scala.Unit");
            for (at, node) in nodes.iter().enumerate() {
                let kind = node.kind();
                if kind == "ERROR" {
                    r.all(*node);
                } else if is_definition(kind) {
                    r.declarations(std::slice::from_ref(node), None);
                } else {
                    let expected = if at + 1 == nodes.len() { expected } else { 0 };
                    value = r.whole(*node, expected);
                }
            }
            r.companions(None);
            value
        };
        let scoped = |n: &Node<'_>| is_definition(n.kind()) && !n.kind().starts_with("va");
        if nodes.iter().any(scoped) {
            let scope = self.b.open();
            self.nested(scope, run)
        } else {
            self.block(run)
        }
    }

    /// Number of `_` in an expression that belong to it.
    fn wildcards(node: Node<'_>) -> usize {
        match node.kind() {
            "wildcard" => 1,
            "block"
            | "case_block"
            | "lambda_expression"
            | "parenthesized_expression"
            | "match_expression"
            | "template_body"
            | "indented_block"
            | "for_expression" => match node.kind() {
                "match_expression" => field(node, "value").map_or(0, Self::wildcards),
                _ => 0,
            },
            "arguments" => {
                let own = |n: &Node<'_>| match n.kind() {
                    "assignment_expression" => {
                        field(*n, "right").is_some_and(|n| n.kind() == "wildcard")
                    }
                    "ascription_expression" => {
                        children(*n).first().is_some_and(|n| n.kind() == "wildcard")
                    }
                    kind => kind == "wildcard",
                };
                children(node).iter().filter(|n| own(n)).count()
            }
            kind if is_type(kind) || kind.ends_with("_pattern") => 0,
            _ => children(node).into_iter().map(Self::wildcards).sum(),
        }
    }

    /// Whether this is the number that `mend` writes for markup.
    fn markup(&self, node: Node<'_>) -> bool {
        let digit = |c: char| c.is_ascii_digit();
        node.kind() == "integer_literal" && !self.b.text(node).contains(digit)
    }

    /// A complete expression, which is a function if it contains `_`.
    fn whole(&mut self, node: Node<'_>, expected: usize) -> usize {
        let count = match node.kind() {
            "wildcard" | "block" | "arguments" => 0,
            _ => Self::wildcards(node),
        };
        if count == 0 {
            return self.part(node, expected);
        }
        let rows: Vec<_> = (0..count)
            .map(|at| self.b.row(Op::Parameter, &at.to_string(), vec![expected]))
            .collect();
        let outer = std::mem::take(&mut self.holes);
        self.holes = rows.iter().rev().copied().collect();
        let value = self.part(node, 0);
        self.holes = outer;
        let mut at = vec![value, expected, count];
        at.extend(rows);
        self.b.row(Op::Lambda, "", at)
    }

    fn lambda(&mut self, node: Node<'_>, more: &[Node<'_>], expected: usize) -> usize {
        let list = field(node, "parameters");
        let mut body: Vec<_> = children(node);
        body.retain(|n| Some(*n) != list);
        body.extend(more);
        self.block(|r| {
            let mut rows = Vec::new();
            let names = match list {
                Some(list) if list.kind() == "bindings" => children(list),
                Some(only) => vec![only],
                None => vec![],
            };
            for (at, node) in names.iter().enumerate() {
                let ty = field(*node, "type").map(|n| r.ty(n));
                let row =
                    ty.unwrap_or_else(|| r.b.row(Op::Parameter, &at.to_string(), vec![expected]));
                let name = field(*node, "name").unwrap_or(*node);
                let name = plain(r.b.text(name)).to_owned();
                r.b.local(&name, row);
                rows.push(row);
            }
            let value = r.statements(&body, 0);
            let mut at = vec![value, expected, rows.len()];
            at.extend(rows);
            r.b.row(Op::Lambda, "", at)
        })
    }

    /// `{ case .. }`, a function of one argument.
    fn cases_of(&mut self, node: Node<'_>, expected: usize) -> usize {
        let own = self.b.row(Op::Parameter, "0", vec![expected]);
        let value = self.clauses(node, own, 0);
        self.b
            .row(Op::Lambda, "cases", vec![value, expected, 1, own])
    }

    fn clauses(&mut self, node: Node<'_>, value: usize, expected: usize) -> usize {
        let mut results = Vec::new();
        for clause in children(node) {
            if clause.kind() != "case_clause" {
                self.block(|r| r.whole(clause, 0));
                continue;
            }
            results.push(self.block(|r| {
                let pattern = field(clause, "pattern");
                if let Some(pattern) = pattern {
                    r.pattern(pattern, value);
                }
                let mut rest = children(clause);
                rest.retain(|n| Some(*n) != pattern);
                if let Some(guard) = rest.iter().position(|n| n.kind() == "guard") {
                    let guard = rest.remove(guard);
                    r.all(guard);
                }
                r.statements(&rest, expected)
            }));
        }
        self.b.row(Op::Either, "", results)
    }

    fn text(&mut self) -> usize {
        self.known("java.lang.String")
    }

    /// An expression inside of a larger one.
    fn part(&mut self, node: Node<'_>, expected: usize) -> usize {
        let primitive = |r: &mut Self, name: &str| r.b.row(Op::Primitive, name, vec![]);
        match node.kind() {
            "integer_literal" if self.markup(node) => match self.b.text(node).len() {
                1 => self.b.named("scala.xml.Elem", vec![]),
                _ => 0,
            },
            "integer_literal" => {
                let long = self.b.text(node).ends_with(['l', 'L']);
                primitive(self, if long { "long" } else { "int" })
            }
            "floating_point_literal" => {
                let short = self.b.text(node).ends_with(['f', 'F']);
                primitive(self, if short { "float" } else { "double" })
            }
            "boolean_literal" => primitive(self, "boolean"),
            "character_literal" => primitive(self, "char"),
            "null_literal" => primitive(self, "null"),
            "string" => self.text(),
            "interpolated_string_expression" => {
                let name = field(node, "interpolator")
                    .map_or("", |n| self.b.text(n))
                    .to_owned();
                for part in children(node) {
                    if part.kind() == "interpolated_string" {
                        for part in children(part) {
                            self.all(part);
                        }
                    }
                }
                if matches!(name.as_str(), "s" | "f" | "raw") {
                    self.text()
                } else {
                    0
                }
            }
            "unit" => self.known("scala.Unit"),
            "wildcard" => self.holes.pop().unwrap_or_default(),
            "identifier" | "operator_identifier" => match self.b.text(node) {
                "this" => self.b.row(Op::This, "", vec![self.b.scope]),
                "super" => self.b.row(Op::Super, "", vec![self.b.scope]),
                "_" => self.holes.pop().unwrap_or_default(),
                name => {
                    let row = self.b.value(plain(name));
                    self.used(node, row);
                    row
                }
            },
            "field_expression" => self.select(node),
            "stable_identifier" => self.steps(&Self::names(node)),
            "generic_function" => {
                let Some(function) = field(node, "function") else {
                    return 0;
                };
                let types = field(node, "type_arguments");
                if function.kind() == "identifier" && self.b.text(function) == "super" {
                    let name = types.map_or("", |n| self.b.text(n).trim_matches(['[', ']']));
                    return self.b.row(Op::Super, name, vec![self.b.scope]);
                }
                // `x.asInstanceOf[T]` and calls without arguments.
                let types = types.map_or(vec![], |n| self.types(n));
                let (owner, name) = match function.kind() {
                    "field_expression" => {
                        let owner = field(function, "value").map_or(0, |n| self.owner(n));
                        (owner, field(function, "field"))
                    }
                    _ => (0, Some(function)),
                };
                let name = name.map_or("", |n| plain(self.b.text(n)));
                match (name, types.first()) {
                    ("asInstanceOf", Some(&ty)) => ty,
                    ("isInstanceOf", _) => primitive(self, "boolean"),
                    ("classOf", Some(&ty)) => self.b.named("java.lang.Class", vec![ty]),
                    _ => {
                        let mut at = vec![self.b.scope, owner, expected, types.len()];
                        at.extend(types);
                        let row = self.b.row(Op::Call, name, at);
                        self.b.site(node, "call", name, row);
                        row
                    }
                }
            }
            "call_expression" => self.call(node, expected),
            "instance_expression" => self.instance(node, expected),
            "infix_expression" => self.infix(node, expected),
            "prefix_expression" => {
                let value = self.all_parts(node);
                let not = self.b.text(node).starts_with('!');
                self.b
                    .row(Op::Operator, if not { "!" } else { "-" }, vec![value])
            }
            "postfix_expression" => {
                let parts = children(node);
                let [value, name] = parts[..] else {
                    return self.all_parts(node);
                };
                if self.b.text(name) == "_" {
                    return self.reference(value, Some(node), expected);
                }
                let owner = self.part(value, 0);
                let text = self.b.text(name);
                let row = self
                    .b
                    .row(Op::Field, plain(text), vec![owner, self.b.scope]);
                self.b.site(name, "read", text, row);
                row
            }
            "assignment_expression" => {
                let left = field(node, "left").map_or(0, |n| self.part(n, 0));
                if let Some(right) = field(node, "right") {
                    self.argument(right, left);
                }
                self.known("scala.Unit")
            }
            "ascription_expression" => {
                let parts = children(node);
                let ty = parts.last().filter(|_| parts.len() > 1);
                if let Some(repeated) = ty.filter(|n| n.kind() == "repeated_parameter_type") {
                    let _ = repeated;
                    let value = self.whole(parts[0], 0);
                    return self.b.row(Op::Spread, "", vec![value]);
                }
                let ty = ty.map_or(0, |n| self.ty(*n));
                if let Some(value) = parts.first() {
                    self.part(*value, ty);
                }
                ty
            }
            "tuple_expression" if children(node).iter().any(|n| self.markup(*n)) => {
                let mut value = 0;
                for part in children(node) {
                    let row = self.whole(part, 0);
                    if self.markup(part) {
                        value = row;
                    }
                }
                value
            }
            "tuple_expression" => {
                let parts: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| self.whole(n, 0))
                    .collect();
                self.tuple(parts)
            }
            "parenthesized_expression" => {
                let inner = children(node);
                let mut value = 0;
                for part in inner {
                    value = self.block(|r| r.whole(part, expected));
                }
                value
            }
            "block" | "indented_block" => self.statements(&children(node), expected),
            "case_block" | "indented_cases" => self.cases_of(node, expected),
            "lambda_expression" => self.lambda(node, &[], expected),
            "if_expression" => {
                if let Some(condition) = field(node, "condition") {
                    self.part(condition, 0);
                }
                let first = field(node, "consequence").map_or(0, |n| self.part(n, expected));
                let second = field(node, "alternative").map(|n| self.part(n, expected));
                let second = second.unwrap_or_else(|| self.known("scala.Unit"));
                self.b.row(Op::Either, "", vec![first, second])
            }
            "match_expression" => {
                let value = field(node, "value").map_or(0, |n| self.part(n, 0));
                field(node, "body").map_or(0, |n| self.clauses(n, value, expected))
            }
            "try_expression" => {
                let mut values = Vec::new();
                for part in children(node) {
                    match part.kind() {
                        "catch_clause" => {
                            let error = self.known("java.lang.Throwable");
                            for part in children(part) {
                                match part.kind() {
                                    "case_block" | "indented_cases" => {
                                        values.push(self.clauses(part, error, expected));
                                    }
                                    _ => {
                                        self.whole(part, 0);
                                    }
                                }
                            }
                        }
                        "finally_clause" => {
                            self.all(part);
                        }
                        _ => values.push(self.whole(part, expected)),
                    }
                }
                self.b.row(Op::Either, "", values)
            }
            "for_expression" => self.comprehension(node),
            "return_expression" => {
                let result = self.result;
                for part in children(node) {
                    self.whole(part, result);
                }
                primitive(self, "null")
            }
            "throw_expression" => {
                self.all(node);
                primitive(self, "null")
            }
            "while_expression" | "do_while_expression" => {
                self.all(node);
                self.known("scala.Unit")
            }
            kind if is_type(kind) => {
                self.ty(node);
                0
            }
            kind if is_definition(kind) => {
                let scope = self.b.open();
                self.nested(scope, |r| r.template(&[node], None));
                0
            }
            _ => {
                self.all_parts(node);
                0
            }
        }
    }

    /// Parts of an expression that share its `_`.
    fn all_parts(&mut self, node: Node<'_>) -> usize {
        let mut last = 0;
        for part in children(node) {
            last = self.part(part, 0);
        }
        last
    }

    /// Value before a dot, whose name can be a site.
    fn owner(&mut self, node: Node<'_>) -> usize {
        self.part(node, 0)
    }

    /// Enter a name that is not a local one, as an object and as a method without
    /// parentheses.
    fn used(&mut self, node: Node<'_>, row: usize) {
        let text = self.b.text(node);
        // An operator without operands is the rest of an XML literal.
        let name = node.kind() == "identifier";
        if name && self.b.env.iter().all(|l| l.0 != plain(text)) {
            self.b.site(node, "type", text, row);
            self.b.site(node, "read", text, row);
        }
    }

    fn select(&mut self, node: Node<'_>) -> usize {
        let (Some(value), Some(name)) = (field(node, "value"), field(node, "field")) else {
            return self.all_parts(node);
        };
        let text = plain(self.b.text(name));
        if matches!(text, "this" | "super") {
            let class = self.dotted(value);
            if value.kind() == "identifier" {
                let row = self.b.row(Op::This, &class, vec![self.b.scope]);
                self.b.site(value, "type", self.b.text(value), row);
            }
            let op = if text == "this" { Op::This } else { Op::Super };
            return self.b.row(op, &class, vec![self.b.scope]);
        }
        let owner = self.owner(value);
        let row = self.b.row(Op::Field, text, vec![owner, self.b.scope]);
        self.b.site(name, "type", self.b.text(name), row);
        self.b.site(name, "read", self.b.text(name), row);
        row
    }

    /// `f _` and names that can stand for a method.
    fn reference(&mut self, node: Node<'_>, around: Option<Node<'_>>, expected: usize) -> usize {
        let (owner, name) = match node.kind() {
            "field_expression" => {
                let owner = field(node, "value").map_or(0, |n| self.owner(n));
                (owner, field(node, "field"))
            }
            kind if is_name(kind) => (0, Some(node)),
            _ => return self.part(node, expected),
        };
        let text = name.map_or("", |n| self.b.text(n));
        let row = self
            .b
            .row(Op::Method, plain(text), vec![self.b.scope, owner, expected]);
        for place in [Some(node), around, name].into_iter().flatten() {
            self.b.site(place, "method", text, row);
        }
        row
    }

    fn call(&mut self, node: Node<'_>, expected: usize) -> usize {
        let (Some(mut callee), Some(list)) = (field(node, "function"), field(node, "arguments"))
        else {
            return self.all_parts(node);
        };
        let mut types = None;
        if callee.kind() == "generic_function" {
            types = field(callee, "type_arguments");
            callee = field(callee, "function").unwrap_or(callee);
        }
        let row = self.b.reserve();
        let name = match callee.kind() {
            kind if is_name(kind) => Some(callee),
            "field_expression" => field(callee, "field"),
            _ => None,
        };
        let text = name.map_or_else(|| self.b.last(callee), |n| self.b.text(n));
        self.b.site(node, "call", text, row);
        let types = types.map_or(vec![], |n| self.types(n));
        let local = is_name(callee.kind()) && self.b.env.iter().any(|l| l.0 == plain(text));
        if name.is_none() || local || matches!(text, "this" | "super") {
            let value = if text == "this" && self.making {
                0
            } else {
                self.part(callee, 0)
            };
            let mut at = vec![self.b.scope, value];
            at.extend(self.arguments(list, row));
            self.b.fill(row, Op::Apply, "", at);
            return row;
        }
        let owner = match field(callee, "value") {
            Some(value) if callee.kind() == "field_expression" => self.owner(value),
            _ => 0,
        };
        if text.starts_with(char::is_uppercase) && is_name(callee.kind()) {
            // `Name(x)` also names an object, if it calls its `apply`.
            let object = self.b.row(Op::Name, plain(text), vec![self.b.scope]);
            let object = self
                .b
                .row(Op::Object, plain(text), vec![self.b.scope, object, row]);
            self.b.site(callee, "type", text, object);
        }
        let mut at = vec![self.b.scope, owner, expected, types.len()];
        at.extend(types);
        at.extend(self.arguments(list, row));
        self.b.fill(row, Op::Call, plain(text), at);
        row
    }

    fn arguments(&mut self, list: Node<'_>, call: usize) -> Vec<usize> {
        if matches!(
            list.kind(),
            "block" | "case_block" | "colon_argument" | "indented_block" | "indented_cases"
        ) {
            let slot = self.b.row(Op::Slot, "0", vec![call]);
            return vec![self.part(list, slot)];
        }
        let mut rows = Vec::new();
        for (at, node) in children(list).into_iter().enumerate() {
            let slot = self.b.row(Op::Slot, &at.to_string(), vec![call]);
            if node.kind() == "assignment_expression" {
                if let (Some(name), Some(value)) = (field(node, "left"), field(node, "right")) {
                    let name = plain(self.b.text(name)).to_owned();
                    let value = self.argument(value, slot);
                    rows.push(self.b.row(Op::Argument, &name, vec![value]));
                    continue;
                }
            }
            rows.push(self.argument(node, slot));
        }
        rows
    }

    fn argument(&mut self, node: Node<'_>, slot: usize) -> usize {
        // The name of a method can be passed.
        let known = |r: &Self| r.b.env.iter().any(|l| l.0 == plain(r.b.text(node)));
        match node.kind() {
            "identifier" if !known(self) && !matches!(self.b.text(node), "this" | "_") => {
                self.reference(node, None, slot);
            }
            "field_expression" if Self::simple(node) => {
                let last = field(node, "field").map_or("", |n| self.b.text(n));
                if last != "this" {
                    self.reference(node, None, slot);
                }
            }
            _ => {}
        }
        self.whole(node, slot)
    }

    /// Whether a path has only names.
    fn simple(node: Node<'_>) -> bool {
        match node.kind() {
            "identifier" => true,
            "field_expression" => field(node, "value").is_some_and(Self::simple),
            _ => false,
        }
    }

    fn instance(&mut self, node: Node<'_>, expected: usize) -> usize {
        let parts = children(node);
        let mut types = Vec::new();
        for part in parts.iter().filter(|n| is_type(n.kind())) {
            types.push((*part, self.supertype(*part)));
        }
        let lists = fields(node, "arguments");
        let row = match types.first() {
            Some((ty, base)) => {
                let row = self.create(*base, &lists, expected);
                let name = if ty.kind() == "generic_type" {
                    field(*ty, "type")
                } else {
                    Some(*ty)
                };
                self.b
                    .site(node, "new", self.b.last(name.unwrap_or(*ty)), row);
                row
            }
            None => 0,
        };
        let body = parts.iter().find(|n| n.kind() == "template_body");
        match body {
            Some(body) => self.anonymous(
                children(*body),
                Some(*body),
                types.iter().map(|t| t.1).collect(),
            ),
            None => row,
        }
    }

    /// Constructor call with one or more argument lists.
    fn create(&mut self, ty: usize, lists: &[Node<'_>], expected: usize) -> usize {
        let mut row = self.b.reserve();
        let mut at = vec![self.b.scope, ty, expected];
        if let Some(list) = lists.first() {
            at.extend(self.arguments(*list, row));
        }
        self.b.fill(row, Op::New, "", at);
        for list in lists.iter().skip(1) {
            let next = self.b.reserve();
            let mut at = vec![self.b.scope, row];
            at.extend(self.arguments(*list, next));
            self.b.fill(next, Op::Apply, "", at);
            row = next;
        }
        row
    }

    /// Class without a name. Its value has the type of its bases.
    fn anonymous(
        &mut self,
        nodes: Vec<Node<'_>>,
        body: Option<Node<'_>>,
        supers: Vec<usize>,
    ) -> usize {
        let scope = self.b.open();
        let value = match supers[..] {
            [only] => only,
            _ => self.b.row(Op::All, "", supers.clone()),
        };
        self.nested(scope, |r| {
            let header = r.b.open();
            let ty = Type {
                kind: "class".into(),
                supers,
                ..Type::default()
            };
            let (number, scope) = r.b.define(ty, header);
            r.nested(scope, |r| match body {
                Some(body) => r.contents(body, number, scope),
                None => r.template(&nodes, Some(number)),
            });
        });
        value
    }

    fn infix(&mut self, node: Node<'_>, expected: usize) -> usize {
        // The grammar nests to the left, whatever the operators are.
        let (mut operands, mut operators) = (Vec::new(), Vec::new());
        let mut left = node;
        while left.kind() == "infix_expression" {
            let parts = (
                field(left, "left"),
                field(left, "operator"),
                field(left, "right"),
            );
            let (Some(first), Some(operator), Some(right)) = parts else {
                return self.all_parts(node);
            };
            operands.push(right);
            operators.push(operator);
            left = first;
        }
        operands.push(left);
        operands.reverse();
        operators.reverse();
        // `new A with B { .. }`
        if let (true, Some(position)) = (
            left.kind() == "instance_expression",
            operators.iter().position(|n| self.b.text(*n) == "with"),
        ) {
            if position == 0 {
                let mut supers = Vec::new();
                for part in children(left).into_iter().filter(|n| is_type(n.kind())) {
                    supers.push(self.supertype(part));
                }
                self.instance(left, 0);
                let mut body = Vec::new();
                for part in &operands[1..] {
                    let name = field(*part, "function").unwrap_or(*part);
                    supers.push(self.ty(name));
                    body = field(*part, "arguments").map(children).unwrap_or(body);
                }
                return self.anonymous(body, None, supers);
            }
        }
        let names: Vec<_> = operators
            .iter()
            .map(|n| plain(self.b.text(*n)).to_owned())
            .collect();
        self.climb(&operands, &operators, &names, expected)
    }

    /// Split at the weakest operator, for operators of the same strength at the last
    /// one, or at the first one if they end with a colon.
    fn climb(
        &mut self,
        operands: &[Node<'_>],
        operators: &[Node<'_>],
        names: &[String],
        expected: usize,
    ) -> usize {
        let Some(least) = names.iter().map(|n| strength(n)).min() else {
            return operands.first().map_or(0, |n| self.part(*n, expected));
        };
        let mut places = (0..names.len()).filter(|&at| strength(&names[at]) == least);
        let first = places.next().unwrap_or_default();
        let right = names[first].ends_with(':');
        let at = if right {
            first
        } else {
            places.next_back().unwrap_or(first)
        };
        let at_of = at;
        let name = names[at].as_str();
        let row = self.b.reserve();
        let (left, rest) = operands.split_at(at + 1);
        let slot = self.b.row(Op::Slot, "0", vec![row]);
        let simple = matches!(
            name,
            "==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "eq" | "ne"
        );
        if right {
            // `a :: b` is `b.::(a)`.
            let argument = self.climb(left, &operators[..at], &names[..at], slot);
            let owner = self.climb(rest, &operators[at + 1..], &names[at + 1..], 0);
            self.b.site(operators[at], "call", name, row);
            self.b.fill(
                row,
                Op::Call,
                name,
                vec![self.b.scope, owner, expected, 0, argument],
            );
            return row;
        }
        let owner = self.climb(left, &operators[..at], &names[..at], 0);
        if name == "->" {
            let value = self.climb(rest, &operators[at + 1..], &names[at + 1..], 0);
            let pair = self.tuple(vec![owner, value]);
            self.b.fill(row, Op::Either, "", vec![pair]);
            return pair;
        }
        let mut arguments = Vec::new();
        match rest {
            [only]
                if only.kind() == "tuple_expression"
                    && !children(*only).iter().any(|n| self.markup(*n)) =>
            {
                for (at, part) in children(*only).into_iter().enumerate() {
                    let slot = self.b.row(Op::Slot, &at.to_string(), vec![row]);
                    arguments.push(self.argument(part, slot));
                }
            }
            [only] if only.kind() == "unit" => {}
            [only] => arguments.push(self.part(*only, slot)),
            _ => arguments.push(self.climb(rest, &operators[at + 1..], &names[at + 1..], slot)),
        }
        if simple {
            let mut at = vec![owner];
            at.extend(arguments);
            let name = if matches!(name, "eq" | "ne") {
                "=="
            } else {
                name
            };
            self.b.fill(row, Op::Operator, name, at);
            return row;
        }
        let mut at = vec![self.b.scope, owner, expected, 0];
        at.extend(arguments);
        self.b.fill(row, Op::Call, name, at);
        self.b.site(operators[at_of], "call", name, row);
        row
    }

    /// `for (x <- a; y <- b) yield c` is `a.flatMap(x => b.map(y => c))`.
    fn comprehension(&mut self, node: Node<'_>) -> usize {
        let list = child(node, "enumerators").map(children).unwrap_or_default();
        let body = field(node, "body");
        let value = has(node, "yield");
        self.block(|r| r.generators(&list, body, value))
    }

    fn generators(&mut self, list: &[Node<'_>], body: Option<Node<'_>>, value: bool) -> usize {
        let Some((first, rest)) = list.split_first() else {
            return body.map_or(0, |n| self.whole(n, 0));
        };
        let parts = children(*first);
        if first.kind() == "guard" {
            self.all(*first);
            return self.generators(rest, body, value);
        }
        let [pattern, from, ref guards @ ..] = parts[..] else {
            self.all(*first);
            return self.generators(rest, body, value);
        };
        let source = self.block(|r| r.whole(from, 0));
        let last = !rest.iter().any(|n| has(*n, "<-"));
        if !has(*first, "<-") {
            self.pattern(pattern, source);
            for guard in guards {
                self.all(*guard);
            }
            return self.generators(rest, body, value);
        }
        let name = match (value, last) {
            (false, _) => "foreach",
            (true, true) => "map",
            _ => "flatMap",
        };
        let row = self.b.reserve();
        let slot = self.b.row(Op::Slot, "0", vec![row]);
        let own = self.b.row(Op::Parameter, "0", vec![slot]);
        let result = self.block(|r| {
            r.pattern(pattern, own);
            for guard in guards {
                r.all(*guard);
            }
            r.generators(rest, body, value)
        });
        let lambda = self.b.row(Op::Lambda, "", vec![result, slot, 1, own]);
        self.b.fill(
            row,
            Op::Call,
            name,
            vec![self.b.scope, source, 0, 0, lambda],
        );
        row
    }

    // Patterns

    /// Bind the names of a pattern that matches a value of the row.
    fn pattern(&mut self, node: Node<'_>, value: usize) {
        match node.kind() {
            "identifier" => {
                let text = self.b.text(node);
                if text.starts_with(|c: char| c.is_lowercase() || c == '_') {
                    self.b.local(text, value);
                } else {
                    let row = self.part(node, 0);
                    self.b.site(node, "type", text, row);
                }
            }
            "typed_pattern" => {
                let ty = field(node, "type").map_or(0, |n| self.ty(n));
                let narrow = self.b.row(Op::Narrow, "", vec![value, ty]);
                if let Some(pattern) = field(node, "pattern") {
                    self.pattern(pattern, narrow);
                }
            }
            "capture_pattern" => {
                let inner = field(node, "pattern");
                let ty =
                    inner.filter(|n| matches!(n.kind(), "typed_pattern" | "case_class_pattern"));
                let ty = ty.and_then(|n| field(n, "type"));
                let own = match ty {
                    Some(ty) => {
                        let ty = self.ty(ty);
                        self.b.row(Op::Narrow, "", vec![value, ty])
                    }
                    None => value,
                };
                if let Some(name) = field(node, "name") {
                    self.b.local(plain(self.b.text(name)), own);
                }
                if let Some(inner) = inner {
                    self.pattern(inner, value);
                }
            }
            "case_class_pattern" => {
                let name = field(node, "type");
                let ty = name.map_or(0, |n| self.ty(n));
                if let Some(mut name) = name {
                    if name.kind().starts_with("stable") {
                        name = children(name).last().copied().unwrap_or(name);
                    }
                    let object = self
                        .b
                        .row(Op::Object, self.b.text(name), vec![self.b.scope, ty]);
                    self.b.resite(name, "type", self.b.text(name), object);
                }
                let own = self.b.row(Op::Narrow, "", vec![value, ty]);
                let patterns: Vec<_> = fields(node, "pattern");
                let patterns = patterns.into_iter().filter(|n| n.is_named());
                for (at, pattern) in patterns.enumerate() {
                    let part = self.b.row(Op::Component, &at.to_string(), vec![own]);
                    self.pattern(pattern, part);
                }
            }
            "tuple_pattern" => {
                for (at, pattern) in children(node).into_iter().enumerate() {
                    let part = self.b.row(Op::Component, &at.to_string(), vec![value]);
                    self.pattern(pattern, part);
                }
            }
            "infix_pattern" => {
                let (Some(left), Some(name), Some(right)) = (
                    field(node, "left"),
                    field(node, "operator"),
                    field(node, "right"),
                ) else {
                    return;
                };
                let (head, tail) = match self.b.text(name) {
                    "::" | "+:" => (self.b.row(Op::Element, "", vec![value]), value),
                    ":+" => (value, self.b.row(Op::Element, "", vec![value])),
                    _ => {
                        let ty = self.ty(name);
                        let own = self.b.row(Op::Narrow, "", vec![value, ty]);
                        let part = |r: &mut Self, at: &str| r.b.row(Op::Component, at, vec![own]);
                        (part(self, "0"), part(self, "1"))
                    }
                };
                self.pattern(left, head);
                self.pattern(right, tail);
            }
            "repeat_pattern" => {
                let list = self.b.named("scala.collection.immutable.Seq", vec![value]);
                if let Some(pattern) = field(node, "pattern") {
                    self.pattern(pattern, list);
                }
            }
            "alternative_pattern" | "parenthesized_pattern" => {
                for part in children(node) {
                    self.pattern(part, value);
                }
            }
            "wildcard" => {}
            _ => {
                self.part(node, 0);
            }
        }
    }
}
