// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts for the resolver, read from the syntax tree of one file.
//!
//! `file["python"]` holds:
//! - `rows`: expressions. The first element is the operation, see
//!   `Index::compute`. Row zero is unknown and equal rows are shared. Names are
//!   already replaced by what reaches them: assignments in order, joined after
//!   branches and loops, and narrowed by `isinstance`.
//! - `defs`: functions, classes and module variables. `k` is `f`, `c` or `v`,
//!   `n` the name and `l` the line.
//! - `names`: module names as (row at the end of the module, annotation).
//! - `stars`: modules of star imports with their lines. `all` is `__all__`.
//!
//! Sites get `py`, the row of the name that they use. A name that no site covers, such as
//! one in an annotation, becomes one of `file["uses"]`.

use super::super::{runtime, uses::Uses};
use crate::value::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use tree_sitter::{Node, Parser};

type Slot = (u64, u64, u8);
/// What names (or member paths such as `self.x`) hold at a point.
type Env<'s> = HashMap<&'s str, usize>;

const MAX_DEPTH: usize = 200;

/// Names whose subscripts are types, also in aliases, and can hold quoted ones.
#[rustfmt::skip]
const TYPING: &[&str] = &[
    "Annotated", "Callable", "ClassVar", "Dict", "Iterable", "Iterator", "List", "Literal",
    "Mapping", "Optional", "Sequence", "Set", "Tuple", "Type", "Union",
];

#[derive(Clone, Default)]
struct State<'s> {
    env: Env<'s>,
    paths: Env<'s>,
    /// Set after a return, raise, break or continue.
    dead: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Module,
    Function,
    Class(usize),
    /// Comprehension or lambda.
    Block,
}

struct Frame<'s> {
    kind: Kind,
    /// Names bound in the scope, also later ones.
    own: HashSet<&'s str>,
    global: HashSet<&'s str>,
    outer: HashSet<&'s str>,
    annotations: Env<'s>,
    state: State<'s>,
    /// Every binding, for the functions inside.
    all: BTreeMap<&'s str, Vec<usize>>,
    /// Rows for names that a lambda uses before they are bound.
    late: Env<'s>,
}

/// A function whose body waits for the end of the scope around it.
struct Later<'t> {
    node: Node<'t>,
    def: usize,
    class: Option<usize>,
}

#[derive(Default)]
struct Loop<'s> {
    breaks: Vec<State<'s>>,
    continues: Vec<State<'s>>,
}

/// The function that is being read.
#[derive(Clone, Default)]
struct Current<'s> {
    def: Option<usize>,
    class: Option<usize>,
    /// First parameter of a method.
    receiver: Option<&'s str>,
}

#[derive(Default)]
struct Facts<'s, 't> {
    src: &'s str,
    lines: Vec<usize>,
    rows: Vec<Value>,
    seen: HashMap<String, usize>,
    defs: Vec<Value>,
    frames: Vec<Frame<'s>>,
    /// Finished function scopes around the current one.
    outers: Vec<Env<'s>>,
    later: Vec<Later<'t>>,
    loops: Vec<Loop<'s>>,
    current: Current<'s>,
    /// Bindings of the module, once all of it is read.
    module: BTreeMap<&'s str, Vec<usize>>,
    /// Names that functions declare as global.
    globals: BTreeMap<&'s str, Vec<usize>>,
    stars: Vec<Value>,
    all: Option<BTreeSet<&'s str>>,
    /// Bindings by `:=`, which outlive a condition.
    walrus: Vec<(&'s str, usize)>,
    depth: usize,
    /// Reading a quoted annotation, which has positions of its own.
    quoted: bool,
    /// Kind, name and row of each place that uses a name, except in quoted types.
    names: BTreeMap<(u64, u64), (&'static str, &'s str, usize)>,
    /// Modules and functions that are looked up by a name of the running program.
    runtime: Vec<runtime::Place>,
    sites: HashMap<Slot, Vec<(&'s str, usize, usize)>>,
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|n| !matches!(n.kind(), "comment" | "line_continuation"))
        .collect()
}

fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    node.children_by_field_name(name, &mut node.walk())
        .filter(|n| n.is_named())
        .collect()
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

fn token(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|n| n.kind() == kind);
    found
}

fn slot(kind: &str) -> Option<u8> {
    Some(match kind {
        "calls" => b'c',
        "extends" => b'e',
        "decorates" => b'd',
        "imports" => b'm',
        "function_ref" => b'v',
        _ => return None,
    })
}

/// The part of a reference name that the syntax tree is searched for.
fn tail(kind: u8, name: &str) -> &str {
    if kind == b'm' {
        return name;
    }
    let name = name.split('[').next().unwrap_or(name);
    name.rsplit('.').next().unwrap_or(name).trim()
}

fn parse(src: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    let grammar = codegraph_kernel::grammar_for("python")?;
    parser.set_language(&grammar).ok()?;
    parser.parse(src, None)
}

pub(crate) fn annotate(file: &mut Value, src: &str) {
    let Some(tree) = parse(src) else { return };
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
    let sites = file["unresolvedReferences"].as_array();
    for site in sites.into_iter().flatten().filter_map(key) {
        facts.sites.entry(site).or_default();
    }
    facts.module(tree.root_node());
    // Chained calls share a start. Extraction reports the outer one first.
    for slots in facts.sites.values_mut() {
        slots.sort_by_key(|&(name, end, _)| (name, std::cmp::Reverse(end)));
        slots.dedup_by_key(|&mut (name, end, _)| (name, end));
    }
    let mut used: HashMap<(Slot, String), usize> = HashMap::new();
    let sites = file["unresolvedReferences"].as_array_mut();
    for site in sites.into_iter().flatten() {
        let Some(at) = key(site) else { continue };
        let name = tail(at.2, site["referenceName"].as_str().unwrap_or_default()).to_owned();
        let nth = used.entry((at, name.clone())).or_default();
        let mut named = facts.sites[&at].iter().filter(|s| s.0 == name);
        if let Some((_, _, row)) = named.nth(*nth).filter(|s| s.2 != 0) {
            site["py"] = (*row).into();
        }
        *nth += 1;
    }
    let mut uses = Uses::new(file);
    for (&place, &(kind, name, row)) in &facts.names {
        if row != 0 {
            uses.add(kind, name, &[("py", row.into())], place);
        }
    }
    uses.finish(file);
    runtime::record(file, std::mem::take(&mut facts.runtime));
    let frame = facts.frames.pop();
    let mut names = Map::new();
    for (name, rows) in frame.iter().flat_map(|f| &f.all) {
        let end = frame.as_ref().and_then(|f| f.state.env.get(name).copied());
        let mut rows = end.map_or_else(|| rows.clone(), |row| vec![row]);
        rows.extend(facts.globals.remove(name).into_iter().flatten());
        let row = facts.join(rows);
        let annotation = frame.as_ref().and_then(|f| f.annotations.get(name));
        names.insert((*name).into(), json!([row, annotation.unwrap_or(&0)]));
    }
    for (name, rows) in std::mem::take(&mut facts.globals) {
        let row = facts.join(rows);
        names.insert(name.into(), json!([row, 0]));
    }
    file["python"] = json!({"rows":facts.rows, "defs":facts.defs, "names":names,
        "stars":facts.stars, "all":facts.all});
}

/// Names and member paths that a block binds, without nested scopes.
fn bound<'s>(node: Node<'_>, src: &'s str, out: &mut BTreeSet<&'s str>) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        let text = |n: Node<'_>| &src[n.byte_range()];
        match node.kind() {
            "function_definition" | "class_definition" => {
                out.extend(field(node, "name").map(text));
                continue;
            }
            "lambda" => continue,
            "assignment" | "augmented_assignment" | "for_statement" => {
                let left = field(node, "left").into_iter();
                left.for_each(|n| targets(n, src, out));
            }
            "named_expression" => out.extend(field(node, "name").map(text)),
            "as_pattern" => {
                let alias = field(node, "alias").or(node.named_child(1));
                alias
                    .into_iter()
                    .for_each(|n| targets(n.named_child(0).unwrap_or(n), src, out));
            }
            "delete_statement" => {
                children(node)
                    .into_iter()
                    .for_each(|n| targets(n, src, out));
            }
            "import_statement" | "import_from_statement" => {
                for name in fields(node, "name") {
                    let local = match field(name, "alias") {
                        Some(alias) => text(alias),
                        None => text(name).split('.').next().unwrap_or_default().trim(),
                    };
                    out.insert(local);
                }
                continue;
            }
            "case_pattern" => captures(node, src, out),
            _ => {}
        }
        stack.extend(children(node));
    }
}

fn targets<'s>(node: Node<'_>, src: &'s str, out: &mut BTreeSet<&'s str>) {
    match node.kind() {
        "identifier" | "attribute" => {
            out.insert(&src[node.byte_range()]);
        }
        "subscript" => {}
        _ => children(node)
            .into_iter()
            .for_each(|n| targets(n, src, out)),
    }
}

/// Names that a pattern of a `case` captures.
fn captures<'s>(node: Node<'_>, src: &'s str, out: &mut BTreeSet<&'s str>) {
    for child in children(node) {
        match child.kind() {
            "dotted_name" if node.kind() != "class_pattern" && child.named_child_count() == 1 => {
                out.insert(&src[child.byte_range()]);
            }
            "identifier" if matches!(node.kind(), "as_pattern" | "splat_pattern") => {
                out.insert(&src[child.byte_range()]);
            }
            _ => captures(child, src, out),
        }
    }
}

/// `name` or `name.member.member`, which can be narrowed.
fn path(node: Node<'_>) -> bool {
    match node.kind() {
        "identifier" => true,
        "attribute" => field(node, "object").is_some_and(path),
        _ => false,
    }
}

fn root(path: &str) -> &str {
    path.split('.').next().unwrap_or(path)
}

fn within(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl<'s, 't> Facts<'s, 't> {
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

    /// A name in an expression or type.
    fn used(&mut self, node: Node<'_>, row: usize) {
        if self.quoted {
            return;
        }
        let (place, name) = (self.position(node), self.text(node));
        self.names.entry(place).or_insert(("references", name, row));
    }

    /// A name in an import, unless the extractor reports it.
    fn imported(&mut self, node: Node<'_>, row: usize) {
        let ((line, column), name) = (self.position(node), self.text(node));
        if !self.sites.contains_key(&(line, column, b'm')) {
            let site = ("imports", name, row);
            self.names.entry((line, column)).or_insert(site);
        }
    }

    fn add(&mut self, row: Value) -> usize {
        let next = self.rows.len();
        let index = *self.seen.entry(row.to_string()).or_insert(next);
        if index == next {
            self.rows.push(row);
        }
        index
    }

    /// One row for several possible ones.
    fn join(&mut self, mut rows: Vec<usize>) -> usize {
        rows.sort_unstable();
        rows.dedup();
        match rows[..] {
            [] => 0,
            [row] => row,
            _ => {
                let row: Vec<_> = std::iter::once("U".into())
                    .chain(rows.into_iter().map(Value::from))
                    .collect();
                self.add(row.into())
            }
        }
    }

    fn site(&mut self, at: Node<'_>, kind: u8, name: &'s str, row: usize) {
        if self.quoted {
            return;
        }
        let (line, column) = self.position(at);
        if let Some(slots) = self.sites.get_mut(&(line, column, kind)) {
            slots.push((name, at.end_byte(), row));
        }
    }

    fn define(&mut self, kind: &str, node: Node<'_>, name: &str) -> usize {
        let line = node.start_position().row + 1;
        self.defs.push(json!({"k":kind, "n":name, "l":line}));
        self.defs.len() - 1
    }

    // Scopes

    fn top(&mut self) -> &mut Frame<'s> {
        self.frames.last_mut().expect("a scope is open")
    }

    fn state(&mut self) -> &mut State<'s> {
        &mut self.top().state
    }

    fn open(&mut self, kind: Kind, body: Option<Node<'_>>) {
        let mut own = BTreeSet::new();
        if let Some(body) = body.filter(|_| kind != Kind::Module) {
            bound(body, self.src, &mut own);
        }
        self.frames.push(Frame {
            kind,
            own: own.into_iter().filter(|n| !n.contains('.')).collect(),
            global: HashSet::new(),
            outer: HashSet::new(),
            annotations: Env::new(),
            state: State::default(),
            all: BTreeMap::new(),
            late: Env::new(),
        });
    }

    fn name(&mut self, name: &'s str) -> usize {
        let last = self.frames.len();
        for (depth, frame) in self.frames.iter_mut().enumerate().rev() {
            if let Some(row) = frame.state.env.get(name) {
                return *row;
            }
            if frame.global.contains(name) {
                return self.add(json!(["G", name]));
            }
            if frame.kind == Kind::Function && frame.own.contains(name) {
                if frame.outer.contains(name) {
                    break;
                }
                if depth + 1 == last {
                    return 0;
                }
                let row = self.rows.len();
                let row = *frame.late.entry(name).or_insert(row);
                if row == self.rows.len() {
                    self.rows.push(json!(["U"]));
                }
                return row;
            }
        }
        match self.outers.iter().rev().find_map(|scope| scope.get(name)) {
            Some(row) => *row,
            None => self.add(json!(["G", name])),
        }
    }

    /// What an assignment or test left in a member path.
    fn narrowed(&self, path: &str) -> Option<usize> {
        for frame in self.frames.iter().rev() {
            if let Some(row) = frame.state.paths.get(path) {
                return Some(*row);
            }
            if frame.state.env.contains_key(root(path)) {
                return None;
            }
        }
        None
    }

    fn forget(&mut self, path: &str) {
        self.state().paths.retain(|key, _| !within(key, path));
    }

    /// Bind a name to a definition, import or parameter.
    fn bind(&mut self, name: &'s str, row: usize) {
        self.forget(name);
        let frame = self.top();
        frame.state.env.insert(name, row);
        if frame.global.contains(name) {
            self.globals.entry(name).or_default().push(row);
        } else {
            frame.all.entry(name).or_default().push(row);
        }
    }

    /// Bind a name to a value, which is not the function that it came from.
    fn assign(&mut self, at: Node<'_>, name: &'s str, value: usize) {
        let annotation = self.top().annotations.get(name).copied().unwrap_or(0);
        let frame = self.top();
        let own = frame.kind == Kind::Module || frame.global.contains(name);
        let row = if own && at.kind() == "assignment" {
            let def = self.define("v", at, name);
            self.defs[def]["v"] = json!([value, annotation]);
            self.add(json!(["D", def]))
        } else {
            self.add(json!(["=", value, annotation]))
        };
        self.bind(name, row);
        if annotation != 0 {
            // Functions inside see the declared type.
            let row = self.add(json!(["=", 0, annotation]));
            self.top().all.insert(name, vec![row]);
        }
    }

    fn target(&mut self, at: Node<'t>, node: Node<'t>, value: usize) {
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                self.assign(at, name, value);
            }
            "attribute" => self.member(node, value, 0),
            "tuple_pattern" | "list_pattern" | "pattern_list" | "tuple" | "list"
            | "expression_list" => {
                let items = children(node);
                let star = items
                    .iter()
                    .position(|n| n.kind().starts_with("list_splat"));
                for (index, item) in items.iter().enumerate() {
                    let row = match star {
                        Some(star) if index >= star => 0,
                        _ => self.add(json!(["E", value, index])),
                    };
                    self.target(at, *item, row);
                }
            }
            "list_splat_pattern"
            | "list_splat"
            | "parenthesized_expression"
            | "as_pattern_target" => {
                for child in children(node) {
                    let value = if node.kind().starts_with("list") {
                        0
                    } else {
                        value
                    };
                    self.target(at, child, value);
                }
            }
            _ => {
                self.expr(node);
            }
        }
    }

    /// An assignment to `object.name`.
    fn member(&mut self, node: Node<'t>, value: usize, annotation: usize) {
        let (Some(object), Some(name)) = (field(node, "object"), field(node, "attribute")) else {
            return;
        };
        let base = self.expr(object);
        let (name, holder) = (self.text(name), self.text(object));
        if let Some(class) = self
            .current
            .class
            .filter(|_| self.current.receiver == Some(holder))
        {
            let field = &mut self.defs[class][if annotation == 0 { "i" } else { "a" }];
            if annotation != 0 {
                field[name] = annotation.into();
            } else if let Some(rows) = field[name].as_array_mut() {
                rows.push(value.into());
            } else {
                field[name] = json!([value]);
            }
        }
        let own = self.add(json!(["A", base, name]));
        if let Some(name) = field(node, "attribute") {
            self.used(name, own);
        }
        if path(node) {
            let whole = self.text(node);
            self.forget(whole);
            if value != 0 || annotation == 0 {
                let row = self.add(json!(["K", own, value]));
                self.state().paths.insert(whole, row);
            }
        }
    }

    // Flow

    /// Continue where any of the states can lead.
    fn merge(&mut self, states: Vec<State<'s>>) {
        let live: Vec<_> = states.iter().filter(|s| !s.dead).collect();
        let dead = live.is_empty();
        let live = if dead { states.iter().collect() } else { live };
        let Some((first, rest)) = live.split_first() else {
            return;
        };
        let mut result = (*first).clone();
        if !rest.is_empty() {
            let mut names: Vec<_> = live.iter().flat_map(|s| s.env.keys().copied()).collect();
            names.sort_unstable();
            names.dedup();
            for name in names {
                let rows: Vec<_> = live
                    .iter()
                    .filter_map(|s| s.env.get(name).copied())
                    .collect();
                result.env.insert(name, self.join(rows));
            }
            let mut paths: Vec<_> = result.paths.keys().copied().collect();
            paths.sort_unstable();
            for path in paths {
                let rows: Vec<_> = live
                    .iter()
                    .filter_map(|s| s.paths.get(path).copied())
                    .collect();
                if rows.len() == live.len() {
                    result.paths.insert(path, self.join(rows));
                } else {
                    result.paths.remove(path);
                }
            }
        }
        result.dead = dead;
        *self.state() = result;
    }

    fn block(&mut self, node: Option<Node<'t>>) {
        for statement in node.map(children).unwrap_or_default() {
            self.statement(statement);
        }
    }

    /// Read a body that can run again. Its names join what comes round.
    fn repeat(&mut self, whole: Node<'t>, run: impl FnOnce(&mut Self)) -> Vec<State<'s>> {
        let mut names = BTreeSet::new();
        bound(whole, self.src, &mut names);
        let mut joins = Vec::new();
        for name in names {
            self.forget(name);
            if name.contains('.') {
                continue;
            }
            let entry = self.state().env.get(name).copied();
            let row = self.rows.len();
            self.rows.push(json!(["U"]));
            self.rows[row]
                .as_array_mut()
                .expect("a list")
                .extend(entry.map(Value::from));
            self.state().env.insert(name, row);
            joins.push((name, row));
        }
        self.loops.push(Loop::default());
        run(self);
        let mut ends = vec![self.state().clone()];
        let Loop { breaks, continues } = self.loops.pop().unwrap_or_default();
        ends.extend(continues);
        for (name, row) in joins {
            let mut back: Vec<_> = ends
                .iter()
                .filter(|s| !s.dead)
                .filter_map(|s| s.env.get(name).copied())
                .filter(|r| *r != row)
                .collect();
            back.sort_unstable();
            back.dedup();
            let list = self.rows[row].as_array_mut().expect("a list");
            list.extend(back.into_iter().map(Value::from));
        }
        breaks
    }

    /// Whether a condition always holds or never does.
    fn constant(&self, node: Node<'_>) -> Option<bool> {
        match node.kind() {
            "true" => Some(true),
            "false" => Some(false),
            "integer" => Some(self.text(node) != "0"),
            "identifier" | "attribute" => {
                let name = self.text(node);
                (name.rsplit('.').next() == Some("TYPE_CHECKING")).then_some(true)
            }
            "not_operator" => self.constant(field(node, "argument")?).map(|v| !v),
            "parenthesized_expression" => self.constant(node.named_child(0)?),
            // Supported versions are at least 3.9.
            "comparison_operator" if node.named_child_count() == 2 => {
                let (left, right) = (node.named_child(0)?, node.named_child(1)?);
                if !matches!(self.text(left), "sys.version_info" | "sys.version_info[0]") {
                    return None;
                }
                let mut parts = self
                    .text(right)
                    .trim_matches(['(', ')'])
                    .split(',')
                    .map(|n| n.trim().parse::<u32>().unwrap_or(0));
                let version = (parts.next()?, parts.next().unwrap_or(0));
                if version > (3, 9) {
                    return None;
                }
                match self.text(field(node, "operators")?) {
                    ">=" => Some(true),
                    "<" => Some(false),
                    ">" if version < (3, 9) => Some(true),
                    "<=" if version < (3, 9) => Some(false),
                    "==" if version.0 < 3 => Some(false),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Apply what a condition says about names when it is true or false.
    fn narrow(&mut self, node: Node<'t>, truth: bool) {
        let both = |f: &mut Self, l, r| {
            if let (Some(l), Some(r)) = (field(node, l), field(node, r)) {
                f.narrow(l, truth);
                f.narrow(r, truth);
            }
        };
        match node.kind() {
            "parenthesized_expression" => {
                if let Some(inner) = node.named_child(0) {
                    self.narrow(inner, truth);
                }
            }
            "not_operator" => {
                if let Some(inner) = field(node, "argument") {
                    self.narrow(inner, !truth);
                }
            }
            "boolean_operator" => {
                let and = field(node, "operator").is_some_and(|n| n.kind() == "and");
                if and == truth {
                    both(self, "left", "right");
                }
            }
            "call" => {
                let name = field(node, "function").map(|n| self.text(n));
                let items = field(node, "arguments").map(children).unwrap_or_default();
                if let ([subject, class], Some("isinstance" | "issubclass")) = (&items[..], name) {
                    let class = self.silent(*class);
                    self.test(*subject, class, truth, name == Some("issubclass"));
                }
            }
            _ => {}
        }
    }

    /// Evaluate again without recording sites.
    fn silent(&mut self, node: Node<'t>) -> usize {
        let quoted = std::mem::replace(&mut self.quoted, true);
        let row = self.expr(node);
        self.quoted = quoted;
        row
    }

    fn test(&mut self, subject: Node<'t>, class: usize, truth: bool, itself: bool) {
        let subject = match subject.kind() {
            "named_expression" => field(subject, "name").unwrap_or(subject),
            _ => subject,
        };
        if !path(subject) {
            return;
        }
        let old = self.silent(subject);
        let op = if truth { "is" } else { "not" };
        let new = self.add(json!([op, old, class, itself]));
        let name = self.text(subject);
        if subject.kind() == "identifier" {
            self.state().env.insert(name, new);
        } else {
            self.state().paths.insert(name, new);
        }
    }

    /// Run with a condition assumed, then drop the assumption.
    fn assuming<T>(&mut self, node: Node<'t>, truth: bool, run: impl FnOnce(&mut Self) -> T) -> T {
        let saved = self.state().clone();
        let bound = self.walrus.len();
        self.narrow(node, truth);
        let result = run(self);
        *self.state() = saved;
        for (name, row) in self.walrus.split_off(bound) {
            self.state().env.insert(name, row);
            self.walrus.push((name, row));
        }
        result
    }

    // Statements

    fn module(&mut self, root: Node<'t>) {
        self.open(Kind::Module, None);
        self.block(Some(root));
        self.module.clone_from(&self.frames[0].all);
        let mut later = std::mem::take(&mut self.later);
        later.reverse();
        while let Some(next) = later.pop() {
            self.body(next);
        }
    }

    /// Read a function body once everything around it is bound.
    fn body(&mut self, Later { node, def, class }: Later<'t>) {
        let module = std::mem::take(&mut self.frames);
        let current = std::mem::replace(
            &mut self.current,
            Current {
                def: Some(def),
                class,
                receiver: None,
            },
        );
        let loops = std::mem::take(&mut self.loops);
        let body = field(node, "body");
        self.open(Kind::Function, body);
        self.type_parameters(node);
        self.parameters(field(node, "parameters"), def);
        let fixed = self.defs[def]["m"] == "s";
        if class.is_some() && !fixed {
            let first = field(node, "parameters").and_then(|n| n.named_child(0));
            let first = first.filter(|n| matches!(n.kind(), "identifier" | "typed_parameter"));
            let first = first.map(|n| n.named_child(0).unwrap_or(n));
            self.current.receiver = first.map(|n| self.text(n));
        }
        self.block(body);
        let later = std::mem::take(&mut self.later);
        let frame = self.frames.pop().expect("the function scope");
        for (name, row) in &frame.late {
            let rows = frame.all.get(name).into_iter().flatten();
            let list = self.rows[*row].as_array_mut().expect("a list");
            list.extend(rows.map(|r| Value::from(*r)));
        }
        if !later.is_empty() {
            let mut scope = Env::new();
            for (name, rows) in frame.all {
                let row = self.join(rows);
                scope.insert(name, row);
            }
            self.outers.push(scope);
            for next in later {
                self.body(next);
            }
            self.outers.pop();
        }
        self.frames = module;
        self.current = current;
        self.loops = loops;
    }

    fn type_parameters(&mut self, node: Node<'t>) {
        for item in field(node, "type_parameters")
            .map(children)
            .unwrap_or_default()
        {
            let inner = item.named_child(0).unwrap_or(item);
            let (name, limit) = if inner.kind() == "constrained_type" {
                let bound = inner.named_child(1).map_or(0, |n| self.annotation(n));
                (inner.named_child(0).unwrap_or(inner), bound)
            } else {
                (inner, 0)
            };
            let name = self.text(name);
            let row = self.add(json!(["V", name, limit, node.start_byte()]));
            self.top().own.insert(name);
            self.bind(name, row);
        }
    }

    /// Bind parameters. Rows of annotations and defaults were read before.
    fn parameters(&mut self, node: Option<Node<'t>>, def: usize) {
        let list = node.map(children).unwrap_or_default();
        let list = list.into_iter().filter(|n| !n.kind().contains("separator"));
        for (index, item) in list.enumerate() {
            let named = field(item, "name").or_else(|| {
                let inner = item.named_child(0).filter(|_| item.kind() != "identifier");
                inner.map(|n| n.named_child(0).unwrap_or(n)).or(Some(item))
            });
            let Some(name) = named.filter(|n| n.kind() == "identifier") else {
                continue;
            };
            let name = self.text(name);
            let row = self.add(json!(["P", def, index]));
            self.top().own.insert(name);
            self.bind(name, row);
            let annotation = self.defs[def]["p"][index][1].as_u64().unwrap_or(0) as usize;
            if annotation != 0 && !item.kind().contains("splat") {
                self.top().annotations.insert(name, annotation);
            }
        }
    }

    /// Annotations and defaults belong to the scope around the function.
    fn signature(&mut self, node: Option<Node<'t>>) -> Value {
        let mut only = false;
        let mut result = Vec::new();
        for item in node.map(children).unwrap_or_default() {
            if item.kind().contains("separator") {
                only |= item.kind() == "keyword_separator";
                continue;
            }
            let inner = item.named_child(0).unwrap_or(item);
            let star = [item, inner]
                .iter()
                .find_map(|n| match n.kind() {
                    "list_splat_pattern" => Some(1),
                    "dictionary_splat_pattern" => Some(2),
                    _ => None,
                })
                .unwrap_or(0);
            let named = field(item, "name").unwrap_or(if star > 0 || inner != item {
                let inner = if item.kind() == "typed_parameter" {
                    inner
                } else {
                    item
                };
                inner.named_child(0).unwrap_or(inner)
            } else {
                item
            });
            let annotation = field(item, "type").map_or(0, |n| self.annotation(n));
            let default = field(item, "value").map(|n| self.expr(n));
            result.push(json!([self.text(named), annotation, default, star, only]));
            only |= star == 1;
        }
        result.into()
    }

    fn function(&mut self, node: Node<'t>, decorators: &[Node<'t>]) {
        let Some(name) = field(node, "name").map(|n| self.text(n)) else {
            return;
        };
        let marks: Vec<_> = decorators
            .iter()
            .map(|n| self.text(*n).trim_start_matches('@').trim())
            .collect();
        let rows: Vec<_> = decorators.iter().map(|n| self.decorator(*n)).collect();
        let class = match self.top().kind {
            Kind::Class(class) => Some(class),
            _ => None,
        };
        // Annotations can name type parameters of the function.
        self.open(Kind::Block, None);
        self.type_parameters(node);
        let parameters = self.signature(field(node, "parameters"));
        let result = field(node, "return_type").map_or(0, |n| self.annotation(n));
        self.frames.pop();
        let def = self.define("f", node, name);
        let last = |mark: &&str| mark.rsplit('.').next().unwrap_or_default().to_owned();
        let has = |name: &str| marks.iter().any(|m| last(m) == name);
        let mode = if has("staticmethod") || class.is_some() && name == "__new__" {
            "s"
        } else if has("classmethod") || matches!(name, "__init_subclass__" | "__class_getitem__") {
            "c"
        } else {
            ""
        };
        let property = marks.iter().any(|m| {
            let name = last(&m.split('(').next().unwrap_or_default());
            name.to_ascii_lowercase().ends_with("property")
        });
        let fact = &mut self.defs[def];
        fact["p"] = parameters;
        fact["r"] = result.into();
        fact["d"] = json!(rows);
        fact["c"] = json!(class);
        fact["m"] = mode.into();
        fact["prop"] = property.into();
        fact["async"] = token(node, "async").into();
        fact["o"] = json!([]);
        fact["y"] = json!([]);
        self.later.push(Later { node, def, class });
        let before = self.top().state.env.get(name).copied();
        let earlier = before
            .filter(|row| self.rows[*row][0] == "D")
            .and_then(|row| self.rows[row][1].as_u64())
            .map(|d| d as usize)
            .filter(|d| self.defs[*d]["k"] == "f");
        if let Some(earlier) = earlier {
            // The setter of a property keeps its getter.
            let accessor = ["setter", "deleter"].iter().any(|kind| {
                marks
                    .iter()
                    .any(|m| *m == format!("{name}.{kind}").as_str())
            });
            if accessor {
                return;
            }
            if self.defs[earlier]["over"] == true {
                let mut list = self.defs[earlier]["ov"].take();
                match list.as_array_mut() {
                    Some(list) => list.push(earlier.into()),
                    None => list = json!([earlier]),
                }
                self.defs[def]["ov"] = list;
            }
        }
        if has("overload") {
            self.defs[def]["over"] = true.into();
        }
        let row = self.add(json!(["D", def]));
        self.bind(name, row);
    }

    fn class(&mut self, node: Node<'t>, decorators: &[Node<'t>]) {
        let Some(name) = field(node, "name").map(|n| self.text(n)) else {
            return;
        };
        for decorator in decorators {
            self.decorator(*decorator);
        }
        self.open(Kind::Block, None);
        self.type_parameters(node);
        let parameters = std::mem::take(&mut self.top().state.env);
        self.top().state.env.clone_from(&parameters);
        let mut bases = Vec::new();
        let mut meta = 0;
        for base in field(node, "superclasses")
            .map(children)
            .unwrap_or_default()
        {
            match base.kind() {
                "keyword_argument" => {
                    let row = field(base, "value").map_or(0, |n| self.expr(n));
                    if field(base, "name").is_some_and(|n| self.text(n) == "metaclass") {
                        meta = row;
                    }
                }
                "identifier" | "attribute" => {
                    let row = self.expr(base);
                    let name = tail(b'e', self.text(base));
                    self.site(base, b'e', name, row);
                    bases.push(row);
                }
                _ => bases.push(self.annotation(base)),
            }
        }
        self.frames.pop();
        let def = self.define("c", node, name);
        let mut variables: Vec<_> = parameters.into_iter().collect();
        variables.sort_unstable();
        self.defs[def]["g"] = variables.iter().map(|(_, row)| Value::from(*row)).collect();
        self.defs[def]["b"] = json!(bases);
        self.defs[def]["meta"] = meta.into();
        for map in ["m", "a", "i"] {
            self.defs[def][map] = json!({});
        }
        // The body can name the class in annotations and in its functions.
        self.open(Kind::Class(def), None);
        self.top().state.env.extend(variables.iter().copied());
        self.block(field(node, "body"));
        let frame = self.frames.pop().expect("the class scope");
        let mut members = Map::new();
        for (name, rows) in frame.all {
            let row = match frame.state.env.get(name) {
                Some(row) => *row,
                None => self.join(rows),
            };
            members.insert(name.into(), row.into());
        }
        self.defs[def]["m"] = members.into();
        for (name, row) in frame.annotations {
            self.defs[def]["a"][name] = row.into();
        }
        let row = self.add(json!(["D", def]));
        self.bind(name, row);
    }

    fn decorator(&mut self, node: Node<'t>) -> usize {
        let Some(inner) = node.named_child(0) else {
            return 0;
        };
        let row = self.expr(inner);
        let name = match inner.kind() {
            "identifier" => Some(inner),
            "attribute" => field(inner, "attribute"),
            _ => None,
        };
        if let Some(name) = name.map(|n| self.text(n)) {
            self.site(node, b'd', name, row);
        }
        row
    }

    fn import(&mut self, node: Node<'t>) {
        for item in fields(node, "name") {
            let alias = field(item, "alias").map(|n| self.text(n));
            let name = field(item, "name").unwrap_or(item);
            let module = self.text(name);
            let row = self.add(json!(["M", module]));
            self.site(name, b'm', module, row);
            self.imported(name, row);
            let first = module.split('.').next().unwrap_or(module).trim();
            match alias {
                Some(alias) => self.bind(alias, row),
                None => {
                    let row = self.add(json!(["M", first]));
                    self.bind(first, row);
                }
            }
        }
    }

    fn import_from(&mut self, node: Node<'t>) {
        let Some(module) = field(node, "module_name").map(|n| self.text(n)) else {
            return;
        };
        let row = self.add(json!(["M", module]));
        self.site(node, b'm', module, row);
        if let Some(name) = field(node, "module_name") {
            self.imported(name, row);
        }
        if children(node).iter().any(|n| n.kind() == "wildcard_import") {
            let line = node.start_position().row + 1;
            self.stars.push(json!([module, line]));
        }
        for item in fields(node, "name") {
            let name = field(item, "name").unwrap_or(item);
            let row = self.add(json!(["M", module, self.text(name)]));
            let local = field(item, "alias").unwrap_or(name);
            let text = self.text(local);
            self.site(local, b'm', text, row);
            self.site(item, b'm', text, row);
            self.imported(name, row);
            self.bind(text, row);
        }
    }

    fn exports(&mut self, node: Node<'t>, fresh: bool) {
        let Some(right) = field(node, "right") else {
            return;
        };
        let mut names = match (fresh, self.all.take()) {
            (true, _) | (false, None) => BTreeSet::new(),
            (false, Some(names)) => names,
        };
        // Parts from elsewhere are not known, but never wrong to leave out.
        let mut stack = vec![right];
        while let Some(node) = stack.pop() {
            if node.kind() == "string_content" {
                names.insert(self.text(node));
            }
            stack.extend(children(node));
        }
        self.all = Some(names);
    }

    fn assignment(&mut self, node: Node<'t>) -> usize {
        let Some(left) = field(node, "left") else {
            return 0;
        };
        let written = field(node, "type").filter(|n| {
            // On their own these leave the type to the value.
            let name = self.text(*n).rsplit('.').next();
            !matches!(name, Some("Final" | "ClassVar"))
        });
        let annotation = written.map_or(0, |n| self.annotation(n));
        let right = field(node, "right");
        let value = match right {
            Some(right) if right.kind() == "assignment" => self.assignment(right),
            Some(right) => self.expr(right),
            None => 0,
        };
        let global = self.frames.len() == 1 && self.top().kind == Kind::Module;
        if global && self.text(left) == "__all__" {
            self.exports(node, true);
        }
        match left.kind() {
            "identifier" => {
                let name = self.text(left);
                if annotation != 0 {
                    self.top().annotations.insert(name, annotation);
                }
                let class = matches!(self.top().kind, Kind::Class(_));
                if right.is_some() || !class {
                    self.assign(node, name, value);
                }
            }
            "attribute" if annotation != 0 => self.member(left, value, annotation),
            _ => self.target(node, left, value),
        }
        value
    }

    fn leaves(&mut self, node: Node<'t>) -> bool {
        // Calls that never return.
        let call = node.named_child(0).filter(|n| n.kind() == "call");
        let name = call
            .and_then(|n| field(n, "function"))
            .map(|n| self.text(n));
        matches!(
            name,
            Some(
                "sys.exit"
                    | "os._exit"
                    | "exit"
                    | "quit"
                    | "pytest.fail"
                    | "pytest.skip"
                    | "pytest.xfail"
                    | "pytest.exit"
            )
        )
    }

    fn statement(&mut self, node: Node<'t>) {
        if self.depth > MAX_DEPTH {
            return;
        }
        self.depth += 1;
        self.statement_at(node);
        self.depth -= 1;
    }

    fn statement_at(&mut self, node: Node<'t>) {
        match node.kind() {
            "expression_statement" => {
                for child in children(node) {
                    match child.kind() {
                        "assignment" => {
                            self.assignment(child);
                        }
                        "augmented_assignment" => {
                            let left = field(child, "left");
                            let own = self.frames.len() == 1
                                && left.is_some_and(|n| self.text(n) == "__all__");
                            if own {
                                self.exports(child, false);
                            }
                            for part in children(child) {
                                self.expr(part);
                            }
                        }
                        _ => {
                            self.expr(child);
                        }
                    }
                }
                if self.leaves(node) {
                    self.state().dead = true;
                }
            }
            "import_statement" => self.import(node),
            "import_from_statement" => self.import_from(node),
            "function_definition" => self.function(node, &[]),
            "class_definition" => self.class(node, &[]),
            "decorated_definition" => {
                let list = children(node);
                let marks: Vec<_> = list
                    .into_iter()
                    .filter(|n| n.kind() == "decorator")
                    .collect();
                match field(node, "definition") {
                    Some(inner) if inner.kind() == "class_definition" => self.class(inner, &marks),
                    Some(inner) => self.function(inner, &marks),
                    None => {}
                }
            }
            "return_statement" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                if let Some(def) = self.current.def.filter(|_| node.named_child_count() > 0) {
                    if let Some(list) = self.defs[def]["o"].as_array_mut() {
                        list.push(row.into());
                    }
                }
                self.state().dead = true;
            }
            "raise_statement" => {
                self.each(node);
                self.state().dead = true;
            }
            "break_statement" | "continue_statement" => {
                let state = self.state().clone();
                if let Some(inner) = self.loops.last_mut() {
                    if node.kind() == "break_statement" {
                        inner.breaks.push(state);
                    } else {
                        inner.continues.push(state);
                    }
                }
                self.state().dead = true;
            }
            "assert_statement" => {
                self.each(node);
                if let Some(test) = node.named_child(0) {
                    self.narrow(test, true);
                }
            }
            "delete_statement" => {
                self.each(node);
                let mut names = BTreeSet::new();
                targets(node, self.src, &mut names);
                for name in names {
                    self.forget(name);
                    self.state().env.remove(name);
                }
            }
            "global_statement" => {
                let names: Vec<_> = children(node).into_iter().map(|n| self.text(n)).collect();
                self.top().global.extend(names);
            }
            "nonlocal_statement" => {
                let names: Vec<_> = children(node).into_iter().map(|n| self.text(n)).collect();
                self.top().outer.extend(names);
            }
            "if_statement" => self.branch(node),
            "while_statement" => self.while_loop(node),
            "for_statement" => self.for_loop(node),
            "try_statement" => self.attempt(node),
            "with_statement" => {
                for clause in children(node) {
                    if clause.kind() == "with_clause" {
                        for item in children(clause) {
                            self.with_item(node, item);
                        }
                    }
                }
                self.block(field(node, "body"));
            }
            "match_statement" => self.cases(node),
            "type_alias_statement" => {
                let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else {
                    return;
                };
                let row = self.annotation(right);
                let name = self.text(left);
                if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    self.assign(node, name, row);
                }
            }
            "block" => self.block(Some(node)),
            _ => self.each(node),
        }
    }

    fn each(&mut self, node: Node<'t>) {
        for child in children(node) {
            self.expr(child);
        }
    }

    fn with_item(&mut self, at: Node<'t>, item: Node<'t>) {
        let Some(value) = field(item, "value") else {
            return;
        };
        let op = if token(at, "async") { "aw" } else { "W" };
        // `with (a as b, c as d)` is read as a tuple of patterns.
        let parts = match value.kind() {
            "tuple" | "parenthesized_expression" => children(value),
            _ => vec![value],
        };
        for part in parts {
            if part.kind() != "as_pattern" {
                self.expr(part);
                continue;
            }
            let row = part.named_child(0).map_or(0, |n| self.expr(n));
            let row = self.add(json!([op, row]));
            if let Some(alias) = field(part, "alias") {
                self.target(at, alias, row);
            }
        }
    }

    fn branch(&mut self, node: Node<'t>) {
        let mut ends = Vec::new();
        let mut arms = vec![(field(node, "condition"), field(node, "consequence"))];
        for arm in fields(node, "alternative") {
            arms.push(match arm.kind() {
                "elif_clause" => (field(arm, "condition"), field(arm, "consequence")),
                _ => (None, field(arm, "body")),
            });
        }
        let mut open = true;
        for (condition, body) in arms {
            let Some(condition) = condition else {
                self.block(body);
                open = false;
                break;
            };
            self.expr(condition);
            let always = self.constant(condition);
            let before = self.state().clone();
            self.narrow(condition, true);
            self.state().dead |= always == Some(false);
            self.block(body);
            ends.push(std::mem::replace(self.state(), before));
            self.narrow(condition, false);
            self.state().dead |= always == Some(true);
        }
        let _ = open;
        ends.push(self.state().clone());
        self.merge(ends);
    }

    fn while_loop(&mut self, node: Node<'t>) {
        let condition = field(node, "condition");
        let mut exit = State::default();
        let mut ends = self.repeat(node, |f| {
            if let Some(condition) = condition {
                f.expr(condition);
                let always = f.constant(condition);
                let before = f.state().clone();
                f.narrow(condition, false);
                f.state().dead |= always == Some(true);
                exit = std::mem::replace(f.state(), before);
                f.narrow(condition, true);
            }
            f.block(field(node, "body"));
        });
        *self.state() = exit;
        if let Some(other) = field(node, "alternative") {
            self.block(field(other, "body"));
        }
        ends.push(self.state().clone());
        self.merge(ends);
    }

    fn for_loop(&mut self, node: Node<'t>) {
        let right = field(node, "right").map_or(0, |n| self.expr(n));
        let item = self.add(json!(["I", right]));
        let mut exit = State::default();
        let mut ends = self.repeat(node, |f| {
            exit = f.state().clone();
            if let Some(left) = field(node, "left") {
                f.target(node, left, item);
            }
            f.block(field(node, "body"));
        });
        *self.state() = exit;
        if let Some(other) = field(node, "alternative") {
            self.block(field(other, "body"));
        }
        ends.push(self.state().clone());
        self.merge(ends);
    }

    fn attempt(&mut self, node: Node<'t>) {
        let before = self.state().clone();
        self.block(field(node, "body"));
        let after = self.state().clone();
        // Any part of the body can have run when a handler starts.
        let mut partial = after.clone();
        partial.dead = before.dead;
        self.merge(vec![before, partial]);
        let failed = self.state().clone();
        *self.state() = after;
        let clauses = children(node);
        for clause in clauses.iter().filter(|n| n.kind() == "else_clause") {
            self.block(field(*clause, "body"));
        }
        let mut ends = vec![self.state().clone()];
        for clause in &clauses {
            if !matches!(clause.kind(), "except_clause" | "except_group_clause") {
                continue;
            }
            *self.state() = failed.clone();
            for part in children(*clause) {
                match part.kind() {
                    "block" => self.block(Some(part)),
                    "as_pattern" => {
                        let class = part.named_child(0).map_or(0, |n| self.expr(n));
                        let row = self.add(json!(["X", class]));
                        if let Some(alias) = field(part, "alias") {
                            self.target(node, alias, row);
                        }
                    }
                    _ => {
                        self.expr(part);
                    }
                }
            }
            ends.push(self.state().clone());
        }
        self.merge(ends);
        for clause in clauses.iter().filter(|n| n.kind() == "finally_clause") {
            let dead = self.state().dead;
            self.state().dead = false;
            let body = children(*clause).into_iter().find(|n| n.kind() == "block");
            self.block(body);
            self.state().dead |= dead;
        }
    }

    fn cases(&mut self, node: Node<'t>) {
        let subjects = fields(node, "subject");
        let rows: Vec<_> = subjects.iter().map(|n| self.expr(*n)).collect();
        let mut ends = Vec::new();
        for case in field(node, "body").map(children).unwrap_or_default() {
            if case.kind() != "case_clause" {
                continue;
            }
            let before = self.state().clone();
            let mut names = BTreeSet::new();
            for child in children(case) {
                if child.kind() == "case_pattern" {
                    captures(child, self.src, &mut names);
                }
            }
            for name in names {
                self.assign(node, name, 0);
            }
            let patterns: Vec<_> = children(case)
                .into_iter()
                .filter(|n| n.kind() == "case_pattern")
                .collect();
            if let ([subject], [row], [pattern]) = (&subjects[..], &rows[..], &patterns[..]) {
                self.pattern(node, *subject, *row, *pattern);
            }
            for guard in fields(case, "guard") {
                self.each(guard);
                if let Some(test) = guard.named_child(0) {
                    self.narrow(test, true);
                }
            }
            self.block(field(case, "consequence"));
            ends.push(std::mem::replace(self.state(), before));
            // A bare name or `_` takes everything that is left.
            let whole = patterns.first().is_some_and(|p| {
                self.text(*p)
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
            });
            if whole && field(case, "guard").is_none() {
                self.state().dead = true;
            }
        }
        ends.push(self.state().clone());
        self.merge(ends);
    }

    /// `case Class():` and `case Class() as name:`.
    fn pattern(&mut self, at: Node<'t>, subject: Node<'t>, row: usize, pattern: Node<'t>) {
        let Some(inner) = pattern.named_child(0) else {
            return;
        };
        match inner.kind() {
            "class_pattern" => {
                let class = inner.named_child(0).map_or(0, |n| self.dotted(n));
                self.test(subject, class, true, false);
            }
            "as_pattern" => {
                let Some(first) = inner.named_child(0) else {
                    return;
                };
                self.pattern(at, subject, row, first);
                let class = first
                    .named_child(0)
                    .filter(|n| n.kind() == "class_pattern")
                    .and_then(|n| n.named_child(0));
                if let (Some(class), Some(name)) = (class, inner.named_child(1)) {
                    let class = self.dotted(class);
                    let row = self.add(json!(["is", row, class, false]));
                    let name = self.text(name);
                    self.assign(at, name, row);
                }
            }
            _ => {}
        }
    }

    fn dotted(&mut self, node: Node<'t>) -> usize {
        let names = match node.kind() {
            "identifier" => vec![node],
            _ => children(node),
        };
        let mut row = 0;
        for (at, part) in names.into_iter().enumerate() {
            let name = self.text(part);
            row = match at {
                0 => self.name(name),
                _ => self.add(json!(["A", row, name])),
            };
            self.used(part, row);
        }
        row
    }

    // Expressions

    /// A type. Quoted parts are read as code.
    fn annotation(&mut self, node: Node<'t>) -> usize {
        match node.kind() {
            "type" | "parenthesized_expression" => {
                node.named_child(0).map_or(0, |n| self.annotation(n))
            }
            "string" => {
                let mut parts = children(node).into_iter();
                let content = parts.find(|n| n.kind() == "string_content");
                content.map_or(0, |n| self.quote(n))
            }
            "union_type" | "binary_operator" => {
                let parts = children(node);
                let [left, right] = parts[..] else { return 0 };
                let left = self.annotation(left);
                let right = self.annotation(right);
                self.add(json!(["|", left, right]))
            }
            "generic_type" | "subscript" => {
                let parts = children(node);
                let Some((base, rest)) = parts.split_first() else {
                    return 0;
                };
                let name = self.text(*base).rsplit('.').next().unwrap_or_default();
                if name == "Literal" {
                    let items = rest.iter().flat_map(|n| match n.kind() {
                        "type_parameter" => children(*n),
                        _ => vec![*n],
                    });
                    let items = items.map(|n| match n.kind() {
                        "type" => n.named_child(0).unwrap_or(n),
                        _ => n,
                    });
                    let items: Vec<_> = items.collect::<Vec<_>>();
                    let items = items.into_iter().map(|n| self.constant_row(n)).collect();
                    return self.literal("literal", items);
                }
                let base = self.expr(*base);
                let mut items = Vec::new();
                for item in rest {
                    if item.kind() == "type_parameter" {
                        items.extend(children(*item));
                    } else {
                        items.push(*item);
                    }
                }
                if name == "Annotated" {
                    items.truncate(1);
                }
                let items: Vec<_> = items.into_iter().map(|n| self.annotation(n)).collect();
                self.add(json!(["S", base, items]))
            }
            "member_type" => {
                let base = node.named_child(0).map_or(0, |n| self.annotation(n));
                let Some(name) = node.named_child(1) else {
                    return 0;
                };
                let row = self.add(json!(["A", base, self.text(name)]));
                self.used(name, row);
                row
            }
            "list" => {
                let items: Vec<_> = children(node)
                    .into_iter()
                    .map(|n| self.annotation(n))
                    .collect();
                self.add(json!(["L", "list", items]))
            }
            _ => self.expr(node),
        }
    }

    fn quote(&mut self, node: Node<'_>) -> usize {
        let content = self.text(node);
        if self.depth > MAX_DEPTH || content.contains('\\') {
            return 0;
        }
        let Some(tree) = parse(content) else { return 0 };
        let mut inner = Facts {
            src: content,
            rows: std::mem::take(&mut self.rows),
            seen: std::mem::take(&mut self.seen),
            frames: std::mem::take(&mut self.frames),
            outers: std::mem::take(&mut self.outers),
            depth: self.depth + 1,
            quoted: true,
            ..Facts::default()
        };
        let root = tree.root_node();
        let row = match (root.named_child(0), root.named_child_count()) {
            (Some(only), 1) if only.kind() == "expression_statement" => {
                only.named_child(0).map_or(0, |n| inner.annotation(n))
            }
            _ => 0,
        };
        self.rows = inner.rows;
        self.seen = inner.seen;
        self.frames = inner.frames;
        self.outers = inner.outers;
        row
    }

    fn expr(&mut self, node: Node<'t>) -> usize {
        if self.depth > MAX_DEPTH {
            return 0;
        }
        self.depth += 1;
        let row = self.expr_at(node);
        self.depth -= 1;
        row
    }

    fn literal(&mut self, name: &str, items: Vec<usize>) -> usize {
        self.add(json!(["L", name, items]))
    }

    /// A constant with its text, which `Literal` compares.
    fn constant_row(&mut self, node: Node<'t>) -> usize {
        let content = children(node);
        let content = content.iter().find(|n| n.kind() == "string_content");
        let text = self.text(*content.unwrap_or(&node));
        // Long texts are data.
        if text.len() > 40 {
            return self.literal("str", Vec::new());
        }
        self.add(json!(["constant", text]))
    }

    fn expr_at(&mut self, node: Node<'t>) -> usize {
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                let row = self.name(name);
                self.site(node, b'v', name, row);
                self.used(node, row);
                row
            }
            "attribute" => {
                let (Some(object), Some(name)) = (field(node, "object"), field(node, "attribute"))
                else {
                    return 0;
                };
                let base = self.expr(object);
                let text = self.text(name);
                let mut row = self.add(json!(["A", base, text]));
                if let Some(found) = path(node).then(|| self.narrowed(self.text(node))).flatten() {
                    row = found;
                }
                self.site(node, b'v', text, row);
                self.site(name, b'v', text, row);
                self.used(name, row);
                row
            }
            "call" => self.call(node),
            "string" | "concatenated_string" => {
                self.each(node);
                self.constant_row(node)
            }
            "string_start" | "string_content" | "string_end" | "escape_sequence" => 0,
            "integer" | "true" | "false" => self.constant_row(node),
            "float" => self.literal("float", Vec::new()),
            "none" => self.add(json!(["0"])),
            "comparison_operator" => {
                self.each(node);
                self.literal("bool", Vec::new())
            }
            "not_operator" => {
                self.each(node);
                self.literal("bool", Vec::new())
            }
            "parenthesized_expression" => {
                let rows: Vec<_> = children(node).into_iter().map(|n| self.expr(n)).collect();
                rows.last().copied().unwrap_or(0)
            }
            "named_expression" => {
                let value = field(node, "value").map_or(0, |n| self.expr(n));
                if let Some(name) = field(node, "name").map(|n| self.text(n)) {
                    let row = self.add(json!(["=", value, 0]));
                    self.bind(name, row);
                    self.walrus.push((name, row));
                }
                value
            }
            "boolean_operator" => {
                let (Some(left), Some(right)) = (field(node, "left"), field(node, "right")) else {
                    return 0;
                };
                let and = field(node, "operator").is_some_and(|n| n.kind() == "and");
                let first = self.expr(left);
                let second = self.assuming(left, and, |f| f.expr(right));
                // The left side of `and` is only the result when it is false.
                if and {
                    second
                } else {
                    self.join(vec![first, second])
                }
            }
            "conditional_expression" => {
                let parts = children(node);
                let [value, test, other] = parts[..] else {
                    self.each(node);
                    return 0;
                };
                self.expr(test);
                let value = self.assuming(test, true, |f| f.expr(value));
                let other = self.assuming(test, false, |f| f.expr(other));
                self.join(vec![value, other])
            }
            "binary_operator" => {
                let left = field(node, "left").map_or(0, |n| self.expr(n));
                let right = field(node, "right").map_or(0, |n| self.expr(n));
                let name = match field(node, "operator").map(|n| n.kind()) {
                    Some("|") => return self.add(json!(["|", left, right])),
                    Some("+") => "__add__",
                    Some("-") => "__sub__",
                    Some("*") => "__mul__",
                    Some("/") => "__truediv__",
                    Some("//") => "__floordiv__",
                    Some("%") => "__mod__",
                    Some("&") => "__and__",
                    Some("^") => "__xor__",
                    Some("@") => "__matmul__",
                    Some("<<") => "__lshift__",
                    Some(">>") => "__rshift__",
                    _ => "__pow__",
                };
                self.add(json!(["O", left, name, right]))
            }
            "await" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                self.add(json!(["a", row]))
            }
            "yield" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                let row = if token(node, "from") {
                    self.add(json!(["I", row]))
                } else {
                    row
                };
                if let Some(def) = self.current.def {
                    if let Some(list) = self.defs[def]["y"].as_array_mut() {
                        list.push(row.into());
                    }
                    let result = self.defs[def]["r"].clone();
                    return self.add(json!(["Y", result]));
                }
                0
            }
            "subscript" => {
                let base = field(node, "value").map_or("", |n| self.text(n));
                if TYPING.contains(&base.rsplit('.').next().unwrap_or(base)) {
                    return self.annotation(node);
                }
                let value = field(node, "value").map_or(0, |n| self.expr(n));
                let keys = fields(node, "subscript");
                let slice = keys.iter().any(|n| n.kind() == "slice");
                let number = match keys[..] {
                    [key] if key.kind() == "integer" => self.text(key).parse::<u64>().ok(),
                    _ => None,
                };
                let rows: Vec<_> = keys.into_iter().map(|n| self.expr(n)).collect();
                if slice {
                    return self.add(json!(["/", value]));
                }
                self.add(json!(["S", value, rows, number]))
            }
            "slice" => {
                self.each(node);
                0
            }
            "lambda" => {
                let parameters = field(node, "parameters");
                let signature = self.signature(parameters);
                let def = self.define("f", node, "");
                self.defs[def]["p"] = signature;
                self.open(Kind::Block, None);
                self.parameters(parameters, def);
                let row = field(node, "body").map_or(0, |n| self.expr(n));
                self.frames.pop();
                self.defs[def]["o"] = json!([row]);
                self.add(json!(["D", def]))
            }
            "list_comprehension"
            | "set_comprehension"
            | "generator_expression"
            | "dictionary_comprehension" => self.comprehension(node),
            "list" | "set" | "tuple" | "expression_list" => {
                let items = children(node);
                let splat = items.iter().any(|n| n.kind().contains("splat"));
                let rows: Vec<_> = items.into_iter().map(|n| self.expr(n)).collect();
                match node.kind() {
                    "tuple" | "expression_list" if !splat => self.literal("tuple", rows),
                    kind => {
                        let item = self.join(rows);
                        let name = if kind == "set" { "set" } else { "list" };
                        self.literal(name, vec![item])
                    }
                }
            }
            "list_splat" | "list_splat_pattern" => {
                let row = node.named_child(0).map_or(0, |n| self.expr(n));
                self.add(json!(["I", row]))
            }
            "dictionary" => {
                let (mut keys, mut values) = (Vec::new(), Vec::new());
                for item in children(node) {
                    if item.kind() == "pair" {
                        keys.extend(field(item, "key").map(|n| self.expr(n)));
                        values.extend(field(item, "value").map(|n| self.expr(n)));
                    } else {
                        self.each(item);
                    }
                }
                let key = self.join(keys);
                let value = self.join(values);
                self.literal("dict", vec![key, value])
            }
            "type" => self.annotation(node),
            _ => {
                self.each(node);
                0
            }
        }
    }

    fn comprehension(&mut self, node: Node<'t>) -> usize {
        self.open(Kind::Block, None);
        for clause in children(node) {
            match clause.kind() {
                "for_in_clause" => {
                    let right = fields(clause, "right");
                    let rows: Vec<_> = right.into_iter().map(|n| self.expr(n)).collect();
                    let row = rows.first().copied().unwrap_or(0);
                    let item = self.add(json!(["I", row]));
                    if let Some(left) = field(clause, "left") {
                        self.target(clause, left, item);
                    }
                }
                "if_clause" => {
                    self.each(clause);
                    if let Some(test) = clause.named_child(0) {
                        self.narrow(test, true);
                    }
                }
                _ => {}
            }
        }
        let row = match field(node, "body") {
            Some(body) if body.kind() == "pair" => {
                let key = field(body, "key").map_or(0, |n| self.expr(n));
                let value = field(body, "value").map_or(0, |n| self.expr(n));
                self.literal("dict", vec![key, value])
            }
            body => {
                let row = body.map_or(0, |n| self.expr(n));
                let name = if node.kind() == "set_comprehension" {
                    "set"
                } else {
                    "list"
                };
                self.literal(name, vec![row])
            }
        };
        self.frames.pop();
        row
    }

    /// What a name of the module holds, when it is bound only once.
    fn held(&self, row: usize) -> usize {
        let ("G", Some(name)) = (
            self.rows[row][0].as_str().unwrap_or(""),
            self.rows[row][1].as_str(),
        ) else {
            return row;
        };
        match self.module.get(name).map(Vec::as_slice) {
            Some(&[only]) if !self.src.contains(&format!("global {name}")) => only,
            _ => row,
        }
    }

    /// Text of a string, also of one that a name holds.
    fn known(&self, mut row: usize) -> Option<String> {
        for _ in 0..MAX_DEPTH {
            row = self.held(row);
            match self.rows[row][0].as_str()? {
                "=" => row = self.rows[row][1].as_u64()? as usize,
                "D" => {
                    let def = &self.defs[self.rows[row][1].as_u64()? as usize];
                    row = def["v"][0].as_u64()? as usize;
                }
                "constant" => return self.rows[row][1].as_str().map(str::to_owned),
                _ => return None,
            }
        }
        None
    }

    /// `import_module("name")` is the module and `getattr(object, "name")` the member.
    fn looked_up(&mut self, node: Node<'t>, callee: usize, given: &[usize]) -> Option<usize> {
        let of = self.rows[self.held(callee)].clone();
        let list = field(node, "arguments")?;
        let load = match (of[0].as_str()?, of[1].as_str()) {
            ("M", Some("importlib")) if of[2] == "import_module" => "import_module",
            ("A", _) if of[2] == "import_module" => {
                let base = &self.rows[self.held(of[1].as_u64()? as usize)];
                (base == &json!(["M", "importlib"])).then_some("import_module")?
            }
            ("G", Some("__import__")) => "__import__",
            ("G", Some("getattr")) => "getattr",
            _ => return None,
        };
        if load == "getattr" {
            let (&object, &name) = (given.first()?, given.get(1)?);
            let text = self.known(name);
            let Some(text) = text.filter(|t| !t.is_empty() && !t.contains(['.', ' '])) else {
                // Only what is called, or taken from a module, runs code by its name.
                let called = node.parent().is_some_and(|p| {
                    p.kind() == "call" && field(p, "function").is_some_and(|f| f.id() == node.id())
                });
                if (called || self.rows[self.held(object)][0] == "M") && !self.quoted {
                    let (line, column) = self.position(node);
                    self.runtime.push((line, column, "getattr"));
                }
                return None;
            };
            // With a default the member need not exist.
            if given.len() > 2 && self.rows[self.held(object)][0] != "M" {
                return None;
            }
            let row = self.add(json!(["A", object, text]));
            self.spelled(children(list).get(1).copied(), "references", &text, row);
            return Some(row);
        }
        let Some(name) = given.first().and_then(|&row| self.known(row)) else {
            if !self.quoted {
                let (line, column) = self.position(node);
                self.runtime.push((line, column, load));
            }
            return None;
        };
        // A relative name needs the package that the second argument names.
        if name.starts_with('.') {
            return None;
        }
        let whole = self.add(json!(["M", name]));
        self.spelled(children(list).first().copied(), "imports", &name, whole);
        // `__import__("a.b")` gives `a`.
        let first = name.split('.').next().unwrap_or_default();
        Some(if load == "__import__" {
            self.add(json!(["M", first]))
        } else {
            whole
        })
    }

    /// The use of a name that a string holds.
    fn spelled(&mut self, node: Option<Node<'t>>, kind: &'static str, name: &str, row: usize) {
        let Some(node) = node.filter(|_| !self.quoted) else {
            return;
        };
        let text = self.text(node);
        // The name itself, or the variable that holds it.
        let name = text
            .find(name)
            .map_or(text, |at| &text[at..at + name.len()]);
        let place = self.position(node);
        self.names.insert(place, (kind, name, row));
    }

    fn call(&mut self, node: Node<'t>) -> usize {
        let Some(function) = field(node, "function") else {
            return 0;
        };
        let callee = self.expr(function);
        let name = match function.kind() {
            "identifier" => Some(function),
            "attribute" => field(function, "attribute"),
            _ => None,
        };
        let name = name.map(|n| self.text(n));
        if let Some(name) = name {
            self.site(node, b'c', name, callee);
        }
        let mut positional = Vec::new();
        let mut keywords = Map::new();
        let mut open = false;
        let list = field(node, "arguments");
        let items = match list {
            Some(list) if list.kind() == "argument_list" => children(list),
            other => other.into_iter().collect(),
        };
        for (index, item) in items.into_iter().enumerate() {
            match item.kind() {
                "keyword_argument" => {
                    let row = field(item, "value").map_or(0, |n| self.expr(n));
                    let bound = name == Some("TypeVar") && row != 0;
                    let row = match field(item, "value") {
                        Some(value) if bound && value.kind() == "string" => self.annotation(value),
                        _ => row,
                    };
                    if let Some(key) = field(item, "name") {
                        keywords.insert(self.text(key).into(), row.into());
                    }
                }
                "list_splat" | "dictionary_splat" => {
                    self.expr(item);
                    open = true;
                }
                "string" if index == 0 && name == Some("cast") => {
                    positional.push(self.annotation(item));
                }
                _ => positional.push(self.expr(item)),
            }
        }
        if name == Some("super") && function.kind() == "identifier" {
            let first = self.current.receiver.map_or(0, |name| self.name(name));
            return self.add(json!(["super", self.current.class, first, positional]));
        }
        if let Some(row) = self.looked_up(node, callee, &positional) {
            return row;
        }
        self.add(json!(["C", callee, positional, keywords, open]))
    }
}
