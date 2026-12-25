// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Modules, functions, types, classes and instances of Haskell, and what they use.
//!
//! Names bound by patterns, `let`, `where` and `do` are lexical, so they are settled here.
//! All other names need the imports and exports of other files. `file["haskell"]` keeps for
//! the resolver what a module declares, exports and imports.

mod cabal;

pub(crate) use cabal::annotate as annotate_package;

use crate::files::{FastMap, FastSet};
use crate::resolve::Uses;
use crate::trees::Fields;
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::Node;

const SIGNATURE_LIMIT: usize = 400;
const DOC_LIMIT: usize = 2000;
/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 400;

/// What a local name is.
#[derive(Clone, Copy)]
enum Local {
    /// A parameter or a local value. It has no node.
    Value,
    Function(usize),
}

/// The equations of one name.
struct Group<'t, 's> {
    name: &'s str,
    at: Node<'t>,
    from: usize,
    to: usize,
    signature: Option<Node<'t>>,
    equations: Vec<Node<'t>>,
    doc: Option<Node<'t>>,
}

/// The first branch of an `#if` whose other branches are not read.
struct Branch<'s> {
    from: usize,
    to: usize,
    other: &'s str,
}

struct Site<'s> {
    kind: &'static str,
    name: &'s str,
    facts: Vec<(&'static str, Value)>,
    at: usize,
}

struct Reader<'s> {
    path: &'s str,
    source: &'s str,
    lines: Vec<usize>,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    ids: FastSet<String>,
    /// Nodes around the current place.
    inside: Vec<usize>,
    /// Space, name, node, name of the type or class around it, and whether another
    /// branch of the preprocessor declares it too.
    decls: Vec<Value>,
    known: FastSet<(&'static str, &'s str, &'s str)>,
    exports: Value,
    branches: Vec<Branch<'s>>,
    /// `a.b` selects a field and is not a composition.
    dots: bool,
    locals: FastMap<&'s str, Vec<(usize, Local)>>,
    /// Names in the order in which they were bound.
    bound: Vec<&'s str>,
    /// Constructors of `C{..}` patterns in scope, with the number of names before them.
    wild: Vec<(usize, String)>,
    sites: Vec<Site<'s>>,
    depth: usize,
}

fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor);
    found.filter(|n| n.kind() != "comment").collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

fn field<'t>(node: Node<'t>, name: &'static str) -> Option<Node<'t>> {
    node.field(name)
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.children_by_field_name(name, &mut cursor);
    found.filter(|n| n.is_named()).collect()
}

/// The node that has the name of a declared type, class or instance: `T a`, `a + b`, `(T a) b`.
fn head(node: Node) -> Option<Node> {
    if let Some(name) = field(node, "name") {
        return Some(name);
    }
    if let Some(infix) = child(node, "infix") {
        return field(infix, "operator");
    }
    head(child(node, "parens")?)
}

/// The pattern on the left of `=`. `a :| b = x` has the form of a function.
fn left(node: Node) -> Option<Node> {
    field(node, "pattern").or_else(|| {
        let infix = child(node, "infix")?;
        let operator = plain(field(infix, "operator")?);
        operator.kind().starts_with("constructor").then_some(infix)
    })
}

/// Without quotes, parentheses and a module.
fn plain(mut node: Node) -> Node {
    while matches!(
        node.kind(),
        "prefix_id" | "infix_id" | "qualified" | "field_name" | "parens" | "promoted"
    ) {
        let inner = field(node, "id").or_else(|| children(node).into_iter().next());
        let Some(inner) = inner else { break };
        node = inner;
    }
    node
}

/// Literate Haskell with all but the code blank, so that places stay.
pub fn code<'s>(path: &str, source: &'s str) -> Cow<'s, str> {
    if !path.ends_with(".lhs") {
        return source.into();
    }
    let blank = |line: &str| -> String {
        let keep = |c: char| if c == '\n' || c == '\r' { c } else { ' ' };
        // Other characters can take several bytes, and places are bytes.
        line.chars()
            .flat_map(|c| std::iter::repeat_n(keep(c), c.len_utf8()))
            .collect()
    };
    let mut out = String::with_capacity(source.len());
    let mut block = false;
    for line in source.split_inclusive('\n') {
        if line.starts_with("\\begin{code}") || line.starts_with("\\end{code}") {
            block = line.starts_with("\\begin");
            out.push_str(&blank(line));
        } else if block {
            out.push_str(line);
        } else if let Some(rest) = line.strip_prefix('>') {
            out.push(' ');
            out.push_str(rest);
        } else {
            out.push_str(&blank(line));
        }
    }
    out.into()
}

impl<'s> Reader<'s> {
    fn of(&self, node: Node) -> &'s str {
        self.source.get(node.byte_range()).unwrap_or_default()
    }

    fn place(&self, at: usize) -> (u64, u64) {
        let line = self.lines.partition_point(|start| *start <= at);
        let from = self.lines[line - 1];
        let text = self.source.get(from..at).unwrap_or_default();
        (line as u64, text.encode_utf16().count() as u64)
    }

    fn module(&self, node: Node) -> String {
        let text = self.of(node).split_whitespace().collect::<String>();
        text.trim_end_matches('.').to_owned()
    }

    /// The module written in front of a name.
    fn qualifier(&self, node: Node) -> Option<String> {
        let mut at = node;
        while at.kind() != "qualified" {
            if !matches!(
                at.kind(),
                "prefix_id" | "infix_id" | "field_name" | "parens"
            ) {
                return None;
            }
            at = children(at).into_iter().next()?;
        }
        Some(self.module(field(at, "module")?))
    }

    fn declare(&mut self, kind: &str, name: &str, range: (usize, usize)) -> usize {
        let parent = *self.inside.last().unwrap_or(&0);
        let qualified = match self.nodes[parent]["kind"] == "file" {
            true => name.to_owned(),
            false => format!("{}::{name}", self.of_node(parent)),
        };
        let (line, column) = self.place(range.0);
        let (last, width) = self.place(range.1);
        let mut text = format!("{}:{kind}:{qualified}:{line}", self.path);
        let id = loop {
            let digest = Sha256::digest(&text);
            let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
            let id = format!("{kind}:{hex}");
            if self.ids.insert(id.clone()) {
                break id;
            }
            text = format!("{hex}:{column}");
        };
        self.edges
            .push(json!({"source": self.nodes[parent]["id"], "target": id, "kind": "contains"}));
        self.nodes.push(json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": "haskell", "updatedAt": self.now,
            "startLine": line, "endLine": last, "startColumn": column, "endColumn": width,
            "isExported": false,
        }));
        self.nodes.len() - 1
    }

    fn of_node(&self, node: usize) -> &str {
        self.nodes[node]["qualifiedName"]
            .as_str()
            .unwrap_or_default()
    }

    fn describe(&mut self, node: usize, signature: &str, doc: Option<Node>) {
        let mut out = String::new();
        for word in signature.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
            if out.len() > SIGNATURE_LIMIT * 4 {
                break;
            }
        }
        if out.chars().count() > SIGNATURE_LIMIT {
            out = out.chars().take(SIGNATURE_LIMIT - 1).chain(['…']).collect();
        }
        if !out.is_empty() {
            self.nodes[node]["signature"] = out.into();
        }
        let Some(doc) = doc else { return };
        let text = self.of(doc);
        let text = text.trim_start_matches("{-").trim_end_matches("-}");
        let rows = text.lines().map(|row| {
            let row = row.trim().trim_start_matches("--").trim_start();
            row.strip_prefix('|').unwrap_or(row).trim_start()
        });
        let text = rows.collect::<Vec<_>>().join("\n");
        let text: String = text.trim().chars().take(DOC_LIMIT).collect();
        if !text.is_empty() {
            self.nodes[node]["docstring"] = text.into();
        }
    }

    /// Whether a declaration can be another one, by a branch that is not read.
    fn conditional(&self, at: usize, name: &str) -> bool {
        let mut around = self
            .branches
            .iter()
            .filter(|b| (b.from..b.to).contains(&at));
        around.any(|b| {
            b.other.lines().any(|line| {
                !line.starts_with([' ', '\t'])
                    && line
                        .split(|c: char| c.is_whitespace() || "(),`".contains(c))
                        .any(|word| word == name)
            })
        })
    }

    /// Add a declaration that other files can name. `value` has functions, constructors,
    /// fields and methods, `type` has types and classes.
    fn top(&mut self, space: &'static str, name: &'s str, node: usize, parent: &'s str, at: usize) {
        let conditional = self.conditional(at, name);
        self.decls
            .push(json!([space == "type", name, node, parent, conditional]));
        self.nodes[node]["isExported"] = self.exported(space == "type", name, parent).into();
    }

    fn exported(&self, is_type: bool, name: &str, parent: &str) -> bool {
        let Some(list) = self.exports.as_array() else {
            return true;
        };
        list.iter().any(|e| {
            let whole = e[0] == "module" && self.nodes[self.inside[0]]["name"] == e[1];
            let own = e[0] == is_type && e[2] == name;
            let part = !parent.is_empty()
                && e[0] == true
                && e[2] == parent
                && (e[3] == true
                    || e[3]
                        .as_array()
                        .is_some_and(|all| all.iter().any(|c| *c == name)));
            whole || own || part
        })
    }

    // Local names

    fn bind(&mut self, name: &'s str, local: Local) {
        let at = self.bound.len();
        self.locals.entry(name).or_default().push((at, local));
        self.bound.push(name);
    }

    fn scoped(&mut self, read: impl FnOnce(&mut Self)) {
        let (names, wild) = (self.bound.len(), self.wild.len());
        read(self);
        for name in self.bound.drain(names..) {
            if let Some(all) = self.locals.get_mut(name) {
                all.pop();
            }
        }
        self.wild.truncate(wild);
    }

    // Uses

    fn site(
        &mut self,
        kind: &'static str,
        want: &'static str,
        node: Node,
        more: Vec<(&'static str, Value)>,
    ) {
        let name = plain(node);
        let mut facts = vec![("want", want.into())];
        if let Some(module) = self.qualifier(node) {
            facts.push(("module", module.into()));
        }
        facts.extend(more);
        self.sites.push(Site {
            kind,
            name: self.of(name),
            facts,
            at: name.start_byte(),
        });
    }

    /// A name in an expression.
    fn value(&mut self, node: Node) {
        let name = plain(node);
        let kind = match name.kind() {
            "variable" | "operator" => "calls",
            "constructor" | "constructor_operator" | "name" => "instantiates",
            _ => return,
        };
        if kind == "instantiates" || self.qualifier(node).is_some() {
            return self.site(kind, "value", node, Vec::new());
        }
        let text = self.of(name);
        let local = self.locals.get(text).and_then(|all| all.last()).copied();
        let from = local.map_or(0, |(at, _)| at + 1);
        let wild = self.wild.iter().rev().filter(|(at, _)| *at >= from);
        let wild: Vec<Value> = wild.map(|(_, name)| name.as_str().into()).collect();
        let mut facts = Vec::new();
        if !wild.is_empty() {
            facts.push(("fields", wild.into()));
        }
        match local {
            Some((_, Local::Function(node))) => facts.push(("own", node.into())),
            Some(_) if facts.is_empty() => return,
            Some(_) => facts.push(("bound", true.into())),
            None => {}
        }
        self.site(kind, "value", node, facts);
    }

    fn deeper(&mut self, read: impl FnOnce(&mut Self)) {
        if self.depth < DEPTH {
            self.depth += 1;
            read(self);
            self.depth -= 1;
        }
    }

    /// A type, a context or a kind.
    fn types(&mut self, node: Node<'s>) {
        match node.kind() {
            "name" | "operator" | "constructor_operator" => {
                self.site("references", "type", node, Vec::new());
            }
            "constructor" => self.site("references", "value", node, Vec::new()),
            "qualified" | "infix_id" | "prefix_id" => match plain(node).kind() {
                "variable" => {}
                "constructor" => self.site("references", "value", node, Vec::new()),
                _ => self.site("references", "type", node, Vec::new()),
            },
            "variable" | "module" | "field_name" | "deriving_strategy" => {}
            "splice" | "quasiquote" => self.expression(node),
            _ => self.deeper(|r| children(node).into_iter().for_each(|n| r.types(n))),
        }
    }

    /// A pattern. `names` binds its variables, `uses` reports what it names.
    fn pattern(&mut self, node: Node<'s>, names: bool, uses: bool) {
        match node.kind() {
            "variable" => {
                if names {
                    self.bind(self.of(node), Local::Value);
                }
            }
            "constructor" | "constructor_operator" | "qualified" => {
                if uses {
                    self.site("references", "value", node, Vec::new());
                }
            }
            "infix_id" | "prefix_id" => {
                // `(+)` as a parameter.
                let name = plain(node);
                if name.kind().starts_with("constructor") {
                    if uses {
                        self.site("references", "value", node, Vec::new());
                    }
                } else if names {
                    self.bind(self.of(name), Local::Value);
                }
            }
            "view_pattern" => {
                if let Some(call) = field(node, "expression").filter(|_| uses) {
                    self.expression(call);
                }
                if let Some(inner) = field(node, "pattern") {
                    self.pattern(inner, names, uses);
                }
            }
            "signature" => {
                if let Some(inner) = field(node, "pattern") {
                    self.pattern(inner, names, uses);
                }
                if let Some(kind) = field(node, "type").filter(|_| uses) {
                    self.types(kind);
                }
            }
            "type_binder" | "explicit_type" | "type_application" => {
                if uses {
                    self.types(node);
                }
            }
            "splice" | "quasiquote" => {
                if uses {
                    self.expression(node);
                }
            }
            "record" => self.record_pattern(node, names, uses),
            "literal" | "operator" | "module" => {}
            _ => self.deeper(|r| {
                for n in children(node) {
                    r.pattern(n, names, uses);
                }
            }),
        }
    }

    /// The constructor of a record with its module.
    fn constructor(&self, node: Node) -> Option<String> {
        let name = plain(node);
        if !name.kind().starts_with("constructor") {
            return None;
        }
        let module = self.qualifier(node).map(|m| m + ".").unwrap_or_default();
        Some(module + self.of(name))
    }

    fn record_pattern(&mut self, node: Node<'s>, names: bool, uses: bool) {
        let Some(name) = field(node, "constructor") else {
            return;
        };
        self.pattern(name, false, uses);
        let owner = self.constructor(name);
        for part in fields(node, "field") {
            if child(part, "wildcard").is_some() {
                if let Some(owner) = owner.clone().filter(|_| names) {
                    self.wild.push((self.bound.len(), owner));
                }
                continue;
            }
            let Some(name) = field(part, "field") else {
                continue;
            };
            if uses {
                let facts = owner.iter().map(|o| ("fields", json!([o]))).collect();
                self.site("references", "field", name, facts);
            }
            match field(part, "pattern") {
                Some(inner) => self.pattern(inner, names, uses),
                None if names => self.bind(self.of(plain(name)), Local::Value),
                None => {}
            }
        }
    }

    fn record(&mut self, node: Node<'s>) {
        let Some(from) = field(node, "expression") else {
            return;
        };
        self.expression(from);
        let owner = self.constructor(from);
        for part in fields(node, "field") {
            if let Some(name) = field(part, "field") {
                let name = field(name, "field").unwrap_or(name);
                let facts = owner.iter().map(|o| ("fields", json!([o]))).collect();
                self.site("references", "field", name, facts);
            }
            if let Some(value) = field(part, "expression") {
                self.expression(value);
            }
        }
    }

    /// A statement of `do`, a guard or a part of a comprehension. What it binds stays.
    fn statement(&mut self, node: Node<'s>) {
        match node.kind() {
            "bind" | "generator" | "pattern_guard" => {
                if let Some(value) = field(node, "expression") {
                    self.expression(value);
                }
                if let Some(pattern) = field(node, "pattern") {
                    self.pattern(pattern, true, true);
                }
            }
            "let" => {
                if let Some(binds) = field(node, "binds") {
                    self.binds(binds, |_| {});
                }
            }
            "rec" => {
                let all = fields(node, "statement");
                for part in &all {
                    if let Some(pattern) = field(*part, "pattern") {
                        self.pattern(pattern, true, false);
                    }
                }
                all.into_iter().for_each(|part| self.statement(part));
            }
            _ => self.expression(node),
        }
    }

    fn expression(&mut self, node: Node<'s>) {
        match node.kind() {
            "variable"
            | "constructor"
            | "operator"
            | "constructor_operator"
            | "qualified"
            | "infix_id"
            | "prefix_id" => self.value(node),
            "literal" | "module" | "do_module" | "implicit_variable" | "label" | "field_name" => {}
            "signature" => {
                if let Some(value) = field(node, "expression") {
                    self.expression(value);
                }
                if let Some(kind) = field(node, "type") {
                    self.types(kind);
                }
            }
            "type_application" | "explicit_type" | "quoted_type" => self.types(node),
            "projection" => {
                if let Some(value) = field(node, "expression") {
                    self.deeper(|r| r.expression(value));
                }
                if let Some(name) = field(node, "field").filter(|_| !self.dots) {
                    self.value(name);
                }
            }
            "projection_selector" | "quoted_pattern" | "quoted_decls" => {}
            "th_quoted_name" => match (field(node, "name"), field(node, "type")) {
                (Some(name), _) => self.site("references", "value", name, Vec::new()),
                (_, Some(name)) => self.types(name),
                _ => {}
            },
            "quasiquote" => {
                let name = field(node, "quoter").and_then(|q| children(q).into_iter().next());
                if let Some(name) = name {
                    self.value(name);
                }
            }
            "record" => self.deeper(|r| r.record(node)),
            "do" | "guards" | "rec" => {
                self.deeper(|r| {
                    r.scoped(|r| children(node).into_iter().for_each(|n| r.statement(n)));
                });
            }
            "list_comprehension" => self.deeper(|r| {
                r.scoped(|r| {
                    for part in fields(node, "qualifiers") {
                        children(part).into_iter().for_each(|n| r.statement(n));
                    }
                    if let Some(value) = field(node, "expression") {
                        r.expression(value);
                    }
                });
            }),
            "lambda" => self.deeper(|r| {
                r.scoped(|r| {
                    if let Some(patterns) = field(node, "patterns") {
                        r.pattern(patterns, true, true);
                    }
                    if let Some(value) = field(node, "expression") {
                        r.expression(value);
                    }
                });
            }),
            "alternative" => self.deeper(|r| {
                r.scoped(|r| {
                    for name in ["pattern", "patterns"] {
                        if let Some(pattern) = field(node, name) {
                            r.pattern(pattern, true, true);
                        }
                    }
                    r.clause(node);
                });
            }),
            "let_in" => self.deeper(|r| {
                r.scoped(|r| {
                    let value = field(node, "expression");
                    let read = |r: &mut Self| {
                        if let Some(value) = value {
                            r.expression(value);
                        }
                    };
                    match field(node, "binds") {
                        Some(binds) => r.binds(binds, read),
                        None => read(r),
                    }
                });
            }),
            "match" => self.deeper(|r| r.guarded(node)),
            _ => self.deeper(|r| children(node).into_iter().for_each(|n| r.expression(n))),
        }
    }

    /// `| guard = value`, where the value sees what the guards bind.
    fn guarded(&mut self, node: Node<'s>) {
        self.scoped(|r| {
            if let Some(guards) = field(node, "guards") {
                children(guards).into_iter().for_each(|n| r.statement(n));
            }
            if let Some(value) = field(node, "expression") {
                r.expression(value);
            }
        });
    }

    /// The right sides of an equation or alternative with its `where`.
    fn clause(&mut self, node: Node<'s>) {
        let read = |r: &mut Self| fields(node, "match").into_iter().for_each(|m| r.guarded(m));
        match field(node, "binds") {
            Some(binds) => self.binds(binds, read),
            None => read(self),
        }
    }

    // Declarations

    /// The name that an equation defines.
    fn defined<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        if left(node).is_some() {
            return None;
        }
        let name = field(node, "name").or_else(|| {
            let infix = child(node, "infix").and_then(|i| field(i, "operator"));
            infix.or_else(|| self.defined(field(node, "parens")?))
        })?;
        Some(plain(name))
    }

    /// Signatures and equations by name. All else is given to `other`.
    fn groups(
        &mut self,
        nodes: Vec<Node<'s>>,
        mut other: impl FnMut(&mut Self, Node<'s>, Option<Node<'s>>),
    ) -> Vec<Group<'s, 's>> {
        let mut groups: Vec<Group> = Vec::new();
        let mut signatures: FastMap<&str, Node> = FastMap::default();
        // The signature or comment just before.
        let (mut near, mut doc) = (None::<Node>, None::<Node>);
        let mut open = false;
        for node in nodes {
            match node.kind() {
                "pragma" | "cpp" | "fixity" => {}
                "haddock" => {
                    if !self.of(node).starts_with("-- ^") {
                        doc = Some(node);
                    }
                }
                "signature" => {
                    let mut names = fields(node, "name");
                    names.extend(field(node, "names").into_iter().flat_map(children));
                    for name in &names {
                        signatures.insert(self.of(plain(*name)), node);
                    }
                    near = Some(node);
                    open = false;
                }
                "function" | "bind" if self.defined(node).is_some() => {
                    let Some(at) = self.defined(node) else {
                        continue;
                    };
                    let name = self.of(at);
                    let last = groups.last_mut().filter(|g| open && g.name == name);
                    if let Some(last) = last.filter(|_| node.kind() == "function") {
                        last.to = node.end_byte();
                        last.equations.push(node);
                        continue;
                    }
                    let own = near
                        .filter(|s| field(*s, "name").is_some_and(|n| self.of(plain(n)) == name));
                    groups.push(Group {
                        name,
                        at,
                        from: own.unwrap_or(node).start_byte(),
                        to: node.end_byte(),
                        signature: signatures.get(name).copied(),
                        equations: vec![node],
                        doc: doc.take(),
                    });
                    (near, open) = (None, true);
                }
                _ => {
                    other(self, node, doc.take());
                    (near, open) = (None, false);
                }
            }
        }
        groups
    }

    fn head_patterns(&mut self, node: Node<'s>) {
        if let Some(inner) = field(node, "parens") {
            self.head_patterns(inner);
        }
        if let Some(infix) = child(node, "infix") {
            for side in ["left_operand", "right_operand"] {
                if let Some(pattern) = field(infix, side) {
                    self.pattern(pattern, true, true);
                }
            }
        }
        if let Some(patterns) = field(node, "patterns") {
            self.pattern(patterns, true, true);
        }
    }

    fn equations(&mut self, group: &Group<'s, 's>) {
        for node in &group.equations {
            self.scoped(|r| {
                r.head_patterns(*node);
                r.clause(*node);
            });
        }
    }

    /// A node for the equations of one name.
    fn function(&mut self, kind: &str, group: &Group<'s, 's>) -> usize {
        let node = self.declare(kind, group.name, (group.from, group.to));
        let text = match group.signature {
            Some(signature) => self.of(signature),
            None => {
                let first = group.equations[0];
                let end = ["match", "binds"].iter().filter_map(|f| field(first, f));
                let end = end
                    .map(|n| n.start_byte())
                    .min()
                    .unwrap_or(first.end_byte());
                self.source.get(first.start_byte()..end).unwrap_or_default()
            }
        };
        self.describe(node, text, group.doc);
        node
    }

    fn within(&mut self, node: usize, read: impl FnOnce(&mut Self)) {
        self.inside.push(node);
        read(self);
        self.inside.pop();
    }

    /// `let` or `where`: all names are in scope in all of it and in `body`.
    fn binds(&mut self, node: Node<'s>, body: impl FnOnce(&mut Self)) {
        let all = children(node);
        let mut patterns = Vec::new();
        let groups = self.groups(all.clone(), |_, n, _| patterns.push(n));
        let mut declared = Vec::new();
        for group in &groups {
            // A local value is read with the function around it.
            let first = group.equations[0];
            if first.kind() == "function" {
                let own = self.function("function", group);
                self.bind(group.name, Local::Function(own));
                declared.push(Some(own));
            } else {
                self.bind(group.name, Local::Value);
                declared.push(None);
            }
        }
        for part in &patterns {
            if let Some(pattern) = left(*part) {
                self.pattern(pattern, true, false);
            }
        }
        for part in patterns {
            if let Some(pattern) = left(part) {
                self.pattern(pattern, false, true);
            }
            self.scoped(|r| r.clause(part));
        }
        for part in all.iter().filter(|n| n.kind() == "signature") {
            if let Some(kind) = field(*part, "type") {
                self.types(kind);
            }
        }
        for (group, own) in groups.iter().zip(declared) {
            match own {
                Some(own) => self.within(own, |r| r.equations(group)),
                None => self.equations(group),
            }
        }
        body(self);
    }

    fn member(
        &mut self,
        kind: &str,
        name: Node<'s>,
        parent: &'s str,
        whole: Node,
    ) -> Option<usize> {
        let text = self.of(name);
        // Several constructors can share a field.
        if !self
            .known
            .insert((if kind == "field" { "field" } else { "" }, parent, text))
        {
            return None;
        }
        let node = self.declare(kind, text, (name.start_byte(), whole.end_byte()));
        self.describe(node, self.of(whole), None);
        self.top("value", text, node, parent, name.start_byte());
        Some(node)
    }

    fn record_fields(&mut self, node: Node<'s>, parent: &'s str) {
        for part in fields(node, "field") {
            for name in fields(part, "name") {
                self.member("field", plain(name), parent, part);
            }
            for name in ["type", "parameter"] {
                if let Some(kind) = field(part, name) {
                    self.types(kind);
                }
            }
        }
    }

    /// The constructors of a type and its `deriving`.
    fn constructors(&mut self, node: Node<'s>, parent: &'s str) {
        let mut all = Vec::new();
        for list in ["constructors", "constructor"] {
            for part in fields(node, list) {
                match part.kind() {
                    "newtype_constructor" => all.push(part),
                    _ => all.extend(fields(part, "constructor")),
                }
            }
        }
        for whole in all {
            if let Some(context) = field(whole, "context") {
                self.types(context);
            }
            let body = match whole.kind() {
                "data_constructor" => field(whole, "constructor").unwrap_or(whole),
                _ => whole,
            };
            let mut names = fields(body, "name");
            names.extend(field(body, "names").into_iter().flat_map(children));
            if body.kind() == "infix" {
                names.extend(field(body, "operator"));
                for side in ["left_operand", "right_operand"] {
                    if let Some(kind) = field(body, side) {
                        self.types(kind);
                    }
                }
            }
            for name in names {
                self.member("enum_member", plain(name), parent, whole);
            }
            if let Some(list) = field(body, "fields") {
                self.record_fields(list, parent);
            }
            if whole.kind() == "gadt_constructor" {
                if let Some(kind) = field(whole, "type") {
                    if let Some(list) = field(kind, "fields") {
                        self.record_fields(list, parent);
                    }
                    let parts = children(kind).into_iter().filter(|n| n.kind() != "fields");
                    parts.for_each(|n| self.types(n));
                }
            } else if body.kind() != "infix" {
                for part in fields(body, "field") {
                    match part.kind() {
                        "record" => self.record_fields(part, parent),
                        _ => self.types(part),
                    }
                }
            }
        }
        for deriving in fields(node, "deriving") {
            if let Some(list) = field(deriving, "classes") {
                self.derived(list);
            }
            if let Some(via) = field(deriving, "via") {
                self.types(via);
            }
        }
    }

    fn derived(&mut self, node: Node<'s>) {
        match node.kind() {
            "name" | "qualified" => self.site("implements", "type", node, Vec::new()),
            "tuple" | "parens" => children(node).into_iter().for_each(|n| self.derived(n)),
            _ => self.types(node),
        }
    }

    /// The types in the head of a declaration, without its own name.
    fn parameters(&mut self, node: Node<'s>) {
        for name in ["patterns", "kind", "context"] {
            if let Some(part) = field(node, name) {
                self.types(part);
            }
        }
    }

    fn type_like(
        &mut self,
        node: Node<'s>,
        kind: &str,
        parent: &'s str,
        start: Option<usize>,
        doc: Option<Node<'s>>,
    ) -> Option<(usize, &'s str)> {
        let at = plain(head(node)?);
        let name = self.of(at);
        let from = start.unwrap_or(node.start_byte());
        let own = self.declare(kind, name, (from, node.end_byte()));
        self.top("type", name, own, parent, at.start_byte());
        let body = [
            "constructors",
            "constructor",
            "declarations",
            "deriving",
            "closed_family",
        ];
        let end = body.iter().filter_map(|f| field(node, f));
        let end = end.map(|n| n.start_byte()).min().unwrap_or(node.end_byte());
        let text = self.source.get(node.start_byte()..end).unwrap_or_default();
        let text = text.trim_end().trim_end_matches('=').trim_end();
        let text = text.strip_suffix("where").unwrap_or(text);
        self.describe(own, text, doc);
        Some((own, name))
    }

    fn data(&mut self, node: Node<'s>, start: Option<usize>, doc: Option<Node<'s>>) {
        let list = field(node, "constructors");
        let several = list.is_some_and(|l| fields(l, "constructor").len() > 1);
        let kind = if several { "enum" } else { "struct" };
        if let Some((own, name)) = self.type_like(node, kind, "", start, doc) {
            self.within(own, |r| {
                r.parameters(node);
                r.constructors(node, name);
            });
        }
    }

    /// A type or data family, a synonym, or an instance of a family.
    fn family(
        &mut self,
        node: Node<'s>,
        parent: &'s str,
        start: Option<usize>,
        doc: Option<Node<'s>>,
    ) {
        match node.kind() {
            "data_instance" => {
                for part in children(node) {
                    let Some(name) = head(part) else { continue };
                    self.site("references", "type", name, Vec::new());
                    self.parameters(part);
                    self.constructors(part, self.of(plain(name)));
                }
            }
            "type_instance" => self.types(node),
            _ => {
                let Some((own, _)) = self.type_like(node, "type_alias", parent, start, doc) else {
                    return;
                };
                self.within(own, |r| {
                    r.parameters(node);
                    if let Some(kind) = field(node, "type") {
                        r.types(kind);
                    }
                    for part in field(node, "closed_family").into_iter().flat_map(children) {
                        for part in children(part) {
                            if Some(part) != field(part, "name") && part.kind() != "name" {
                                r.types(part);
                            }
                        }
                        // The right side can be one name.
                        let right = children(part).into_iter().next_back();
                        if let Some(right) = right.filter(|n| n.kind() == "name") {
                            r.types(right);
                        }
                    }
                });
            }
        }
    }

    fn class(&mut self, node: Node<'s>, start: Option<usize>, doc: Option<Node<'s>>) {
        let Some((own, name)) = self.type_like(node, "trait", "", start, doc) else {
            return;
        };
        self.within(own, |r| {
            r.parameters(node);
            let parts = field(node, "declarations")
                .map(children)
                .unwrap_or_default();
            for part in &parts {
                match part.kind() {
                    "signature" => {
                        let mut names = fields(*part, "name");
                        names.extend(field(*part, "names").into_iter().flat_map(children));
                        for method in names {
                            r.member("method", plain(method), name, *part);
                        }
                        if let Some(kind) = field(*part, "type") {
                            r.types(kind);
                        }
                    }
                    "default_signature" => {
                        let inner = field(*part, "signature").and_then(|s| field(s, "type"));
                        if let Some(kind) = inner {
                            r.types(kind);
                        }
                    }
                    _ => {}
                }
            }
            let groups = r.groups(parts, |r, n, doc| {
                if matches!(n.kind(), "type_family" | "data_family" | "type_instance") {
                    r.family(n, name, None, doc);
                }
            });
            groups.iter().for_each(|group| r.equations(group));
        });
    }

    fn instance(&mut self, node: Node<'s>, doc: Option<Node<'s>>) {
        let Some(class) = head(node) else { return };
        let list = field(node, "declarations");
        let text = self.source.get(class.start_byte()..).unwrap_or_default();
        let end = list.map_or(node.end_byte(), |l| l.start_byte()) - class.start_byte();
        let text = text.get(..end).unwrap_or_default().trim_end();
        let text = text.strip_suffix("where").unwrap_or(text);
        let infix = child(node, "infix").map(|i| self.of(i));
        let name: Vec<_> = infix.unwrap_or(text).split_whitespace().collect();
        let name: String = name.join(" ").chars().take(120).collect();
        let own = self.declare("class", &name, (node.start_byte(), node.end_byte()));
        self.nodes[own]["isExported"] = true.into();
        let from = node.start_byte();
        let end = list.map_or(node.end_byte(), |l| l.start_byte());
        let text = self.source.get(from..end).unwrap_or_default().trim_end();
        self.describe(own, text.strip_suffix("where").unwrap_or(text), doc);
        self.within(own, |r| {
            r.site("implements", "type", class, Vec::new());
            r.parameters(node);
            for side in ["left_operand", "right_operand"] {
                let part = child(node, "infix").and_then(|i| field(i, side));
                if let Some(part) = part {
                    r.types(part);
                }
            }
            let parts = list.map(children).unwrap_or_default();
            for part in parts.iter().filter(|p| p.kind() == "signature") {
                if let Some(kind) = field(*part, "type") {
                    r.types(kind);
                }
            }
            let groups = r.groups(parts, |r, n, _| {
                if matches!(n.kind(), "data_instance" | "type_instance") {
                    r.family(n, "", None, None);
                }
            });
            for group in &groups {
                let own = r.function("method", group);
                r.nodes[own]["isExported"] = true.into();
                let module = r.qualifier(class).map(|m| m + ".").unwrap_or_default();
                let class = module + r.of(plain(class));
                r.sites.push(Site {
                    kind: "implements",
                    name: group.name,
                    facts: vec![("want", "method".into()), ("class", class.into())],
                    at: group.at.start_byte(),
                });
                r.within(own, |r| r.equations(group));
            }
        });
    }

    fn synonym(&mut self, node: Node<'s>, doc: Option<Node<'s>>) {
        let Some(equation) = child(node, "equation") else {
            let kind = child(node, "signature").and_then(|s| field(s, "type"));
            if let Some(kind) = kind {
                self.types(kind);
            }
            return;
        };
        let Some(left) = field(equation, "synonym") else {
            return;
        };
        let mut at = left;
        while at.kind() == "apply" {
            let Some(inner) = field(at, "function") else {
                return;
            };
            at = inner;
        }
        at = match at.kind() {
            "infix" => field(at, "operator").unwrap_or(at),
            "record" => field(at, "constructor").unwrap_or(at),
            _ => at,
        };
        let name = self.of(plain(at));
        let own = self.declare("enum_member", name, (node.start_byte(), node.end_byte()));
        self.top("value", name, own, "", at.start_byte());
        self.describe(own, self.of(node), doc);
        self.within(own, |r| {
            for part in fields(left, "field") {
                if let Some(field) = field(part, "field") {
                    r.member("field", plain(field), name, part);
                }
            }
            r.scoped(|r| {
                r.pattern(left, true, false);
                if let Some(pattern) = field(equation, "pattern") {
                    r.pattern(pattern, false, true);
                }
            });
            for part in field(equation, "constructors")
                .into_iter()
                .flat_map(children)
            {
                r.scoped(|r| {
                    if let Some(pattern) = field(part, "pattern") {
                        r.pattern(pattern, true, false);
                    }
                    r.clause(part);
                });
            }
        });
    }

    fn declarations(&mut self, nodes: Vec<Node<'s>>) {
        for part in nodes.iter().filter(|n| n.kind() == "signature") {
            if let Some(kind) = field(*part, "type") {
                self.types(kind);
            }
        }
        // A kind signature just before its type.
        let mut kinds: Option<(&str, usize)> = None;
        let mut patterns = Vec::new();
        let groups = self.groups(nodes, |r, node, doc| {
            let near = kinds.take();
            let start =
                near.and_then(|(name, start)| (r.of(plain(head(node)?)) == name).then_some(start));
            match node.kind() {
                "kind_signature" => {
                    if let Some(name) = head(node) {
                        kinds = Some((r.of(plain(name)), node.start_byte()));
                    }
                    r.parameters(node);
                }
                "data_type" | "newtype" => r.data(node, start, doc),
                "type_synomym" | "type_family" | "data_family" | "data_instance"
                | "type_instance" => r.family(node, "", start, doc),
                "class" => r.class(node, start, doc),
                "instance" => r.instance(node, doc),
                "deriving_instance" => r.types(node),
                "pattern_synonym" => r.synonym(node, doc),
                "foreign_import" => {
                    let signature = field(node, "signature");
                    let name = signature.and_then(|s| field(s, "name")).map(plain);
                    if let Some(name) = name {
                        let text = r.of(name);
                        let own = r.declare("function", text, (node.start_byte(), node.end_byte()));
                        r.top("value", text, own, "", name.start_byte());
                        r.describe(own, r.of(node), doc);
                    }
                    if let Some(kind) = signature.and_then(|s| field(s, "type")) {
                        r.types(kind);
                    }
                }
                "bind" | "function" => patterns.push(node),
                "default_types" | "role_annotation" => {}
                "import" | "foreign_export" => {}
                _ => r.expression(node),
            }
        });
        for node in patterns {
            let Some(pattern) = left(node) else {
                continue;
            };
            let from = self.bound.len();
            self.pattern(pattern, true, true);
            let names: Vec<_> = self.bound.drain(from..).collect();
            for name in names {
                if let Some(all) = self.locals.get_mut(name) {
                    all.pop();
                }
                let own = self.declare("function", name, (node.start_byte(), node.end_byte()));
                self.top("value", name, own, "", node.start_byte());
            }
            self.wild.clear();
            self.clause(node);
        }
        for group in &groups {
            let own = self.function("function", group);
            self.top("value", group.name, own, "", group.at.start_byte());
            self.within(own, |r| r.equations(group));
        }
    }

    // Imports and exports

    /// One entry of an import or export list: whether it is a type, module, name, and the
    /// members with it.
    fn entry(&mut self, node: Node<'s>, module: Option<&str>) -> Option<Value> {
        let names = ["type", "variable", "operator"];
        let name = names.iter().find_map(|f| field(node, f))?;
        let space = field(node, "namespace").map(|n| self.of(n));
        let inner = plain(name);
        let is_type = space != Some("pattern")
            && (matches!(
                inner.kind(),
                "name" | "constructor" | "constructor_operator"
            ) || space == Some("type")
                || field(node, "children").is_some());
        let kind = if module.is_some() {
            "imports"
        } else {
            "references"
        };
        let from = |space: &'static str| {
            let mut facts = vec![("space", space.into())];
            facts.extend(module.map(|m| ("from", m.into())));
            facts
        };
        let want = if is_type { "type" } else { "value" };
        self.site(kind, want, name, from("own"));
        let mut members = Value::Null;
        if let Some(list) = field(node, "children") {
            let all = fields(list, "element");
            if all.iter().any(|n| n.kind() == "all_names") {
                members = true.into();
            } else {
                let mut own: Vec<Value> = Vec::new();
                for part in all {
                    own.push(self.of(plain(part)).into());
                    let mut facts = from("member");
                    let owner = self.qualifier(name).map(|m| m + ".").unwrap_or_default();
                    facts.push(("class", (owner + self.of(inner)).into()));
                    self.site(kind, "member", part, facts);
                }
                members = own.into();
            }
        }
        let qualifier = self.qualifier(name);
        Some(json!([is_type, qualifier, self.of(inner), members]))
    }

    fn import(&mut self, node: Node<'s>) -> Option<Value> {
        let at = field(node, "module")?;
        let module = self.module(at);
        self.sites.push(Site {
            kind: "imports",
            name: self.of(at),
            facts: vec![
                ("want", "module".into()),
                ("module", module.as_str().into()),
            ],
            at: at.start_byte(),
        });
        let list = field(node, "names");
        let mut cursor = node.walk();
        let words: Vec<_> = node.children(&mut cursor).map(|n| n.kind()).collect();
        let hiding = words.contains(&"hiding");
        let qualified = words.contains(&"qualified");
        let alias = field(node, "alias").map(|a| self.module(a));
        let entries = list.map(|list| {
            let all = fields(list, "name").into_iter();
            Value::from(
                all.filter_map(|n| self.entry(n, Some(&module)))
                    .collect::<Vec<_>>(),
            )
        });
        let at = node.start_byte();
        let conditional = self.branches.iter().any(|b| {
            (b.from..b.to).contains(&at) && b.other.lines().any(|l| l.starts_with("import"))
        });
        Some(json!([
            module,
            qualified,
            alias,
            hiding,
            entries.unwrap_or_default(),
            conditional
        ]))
    }

    fn uses(&mut self, file: &mut Value) {
        let mut uses = Uses::new(file);
        for site in std::mem::take(&mut self.sites) {
            uses.add(site.kind, site.name, &site.facts, self.place(site.at));
        }
        uses.finish(file);
    }
}

/// First branches whose other branches the grammar gives as one text.
fn branches<'s>(source: &'s str, root: Node) -> Vec<Branch<'s>> {
    let mut found = Vec::new();
    let mut open = Vec::new();
    let mut todo = vec![root];
    let mut all = Vec::new();
    let mut cursor = root.walk();
    // Most files have none, and the walk visits all nodes.
    if !source.contains("#if") && !source.contains("# if") {
        return found;
    }
    while let Some(node) = todo.pop() {
        if node.kind() == "cpp" {
            all.push(node);
        } else {
            todo.extend(node.named_children(&mut cursor));
        }
    }
    all.sort_by_key(Node::start_byte);
    for node in all {
        let text = source.get(node.byte_range()).unwrap_or_default();
        let word = text.trim_start_matches(['#', ' ', '\t']);
        if word.starts_with("if") {
            open.push(node.end_byte());
        } else if word.starts_with("el") {
            if let Some(from) = open.last() {
                found.push(Branch {
                    from: *from,
                    to: node.start_byte(),
                    other: text,
                });
            }
        } else if word.starts_with("endif") {
            open.pop();
        }
    }
    found
}

pub fn extract<'s>(
    path: &'s str,
    source: &'s str,
    root: Node<'s>,
    hints: bool,
) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file = json!({
        "id": format!("file:{path}"), "kind": "file",
        "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
        "qualifiedName": path, "filePath": path, "language": "haskell", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let breaks = source.bytes().enumerate().filter(|(_, b)| *b == b'\n');
    let mut reader = Reader {
        path,
        source,
        lines: [0]
            .into_iter()
            .chain(breaks.map(|(at, _)| at + 1))
            .collect(),
        now,
        nodes: vec![file],
        edges: Vec::new(),
        ids: FastSet::default(),
        inside: vec![0],
        decls: Vec::new(),
        known: FastSet::default(),
        exports: Value::Null,
        branches: branches(source, root),
        dots: source.contains("OverloadedRecordDot"),
        locals: FastMap::default(),
        bound: Vec::new(),
        wild: Vec::new(),
        sites: Vec::new(),
        depth: 0,
    };
    let mut module = "Main".to_owned();
    let mut imports = Vec::new();
    let mut parts = Vec::new();
    let mut doc = None;
    for node in children(root) {
        match node.kind() {
            "haddock" => {
                doc = Some(node);
                parts.push(node);
            }
            "header" => {
                let Some(name) = field(node, "module") else {
                    continue;
                };
                module = reader.module(name);
                let own = reader.declare("module", &module, (node.start_byte(), root.end_byte()));
                parts.clear();
                reader.nodes[own]["isExported"] = true.into();
                reader.nodes[own]["qualifiedName"] = module.replace('.', "::").into();
                reader.describe(own, &format!("module {module}"), doc.take());
                reader.inside = vec![own];
                if let Some(list) = field(node, "exports") {
                    let mut all = Vec::new();
                    for part in children(list) {
                        if part.kind() == "module_export" {
                            if let Some(name) = field(part, "module") {
                                let text = reader.module(name);
                                reader.sites.push(Site {
                                    kind: "references",
                                    name: reader.of(name),
                                    facts: vec![
                                        ("want", "module".into()),
                                        ("module", text.as_str().into()),
                                        ("space", "alias".into()),
                                    ],
                                    at: name.start_byte(),
                                });
                                all.push(json!(["module", text]));
                            }
                        } else {
                            all.extend(reader.entry(part, None));
                        }
                    }
                    reader.exports = all.into();
                }
            }
            "imports" => {
                for part in children(node) {
                    match part.kind() {
                        "import" => imports.extend(reader.import(part)),
                        "haddock" => parts.push(part),
                        _ => {}
                    }
                }
            }
            "declarations" => {
                for part in children(node) {
                    if part.kind() == "import" {
                        imports.extend(reader.import(part));
                    }
                    parts.push(part);
                }
            }
            _ => {}
        }
    }
    reader.declarations(parts);
    let mut result = json!({"unresolvedReferences": [], "errors": [], "durationMs": 0});
    result["nodes"] = std::mem::take(&mut reader.nodes).into();
    result["edges"] = std::mem::take(&mut reader.edges).into();
    if hints {
        reader.uses(&mut result);
        result["haskell"] = json!({
            "module": module, "node": reader.inside[0], "decls": reader.decls,
            "exports": reader.exports, "imports": imports,
        });
    }
    Ok(result)
}
