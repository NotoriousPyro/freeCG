// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source facts of one Java, Kotlin or Scala file.
//!
//! The readers walk the syntax tree once and fill four tables whose entries refer
//! to each other by index. They are stored as `file["jvm"]`, because resolution
//! sees no source. Sites get `jvm`, the row that they name. A place that no reference
//! names becomes one of `file["uses"]`.

use crate::resolve::{runtime, uses::Uses};
use crate::value::{json, Value};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Line and column.
pub(crate) type Place = (u64, u64);

/// What a row means. `at` holds numbers of other entries, mostly rows. Row zero
/// is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Op {
    #[default]
    Unknown,
    /// Type `name`: scope, arguments.
    Type,
    /// Primitive type `name`, also `void` and `null`.
    Primitive,
    /// Array or variable argument list: element.
    Array,
    /// Function type: receiver, result, parameters.
    Function,
    /// Intersection of types.
    All,
    /// Value, type or package `name`: scope.
    Name,
    /// The same, but a member of a class between two scopes hides a local
    /// variable: inner scope, outer scope, row of the variable.
    Captured,
    /// Member `name` of a value, type or package: owner, scope.
    Field,
    /// Call of `name`: scope, receiver, expected type, number of type arguments,
    /// type arguments, arguments.
    Call,
    /// Constructor call: scope, type, expected type, arguments.
    New,
    /// Call of the value of an expression, or another argument list: scope,
    /// callee, arguments.
    Apply,
    /// `this`, or `this` of the class `name`: scope.
    This,
    /// `super`, or `super` of the type `name`: scope.
    Super,
    /// What iterating or indexing a value yields.
    Element,
    /// Component `name` of a destructured value.
    Component,
    /// Lambda: result, expected type, number of parameters, parameters. The name
    /// tells whether the body is an expression, a statement or a block.
    Lambda,
    /// Type of the parameter `name` (a number) of a lambda: expected type.
    Parameter,
    /// Receiver of a lambda: expected type.
    Receiver,
    /// Type that a call expects for argument `name` (a number): call.
    Slot,
    /// Method reference `name`: scope, owner, expected type.
    Method,
    /// Alternatives of a conditional expression.
    Either,
    /// Operator `name`: operands.
    Operator,
    /// Class literal: type.
    Class,
    /// Named argument: value.
    Argument,
    /// Array passed as several arguments: value.
    Spread,
    /// The object that a name of a type stands for in Scala, or its class: type.
    Object,
    /// Import of `name`: one for a static import.
    Import,
    /// Value without its null type.
    Present,
    /// Value of a type after a match of the other one: value, type.
    Narrow,
    /// Type `name` of a value or type: owner. Without a name, the class around a
    /// scope together with its self type: type, scope.
    Member,
}

const OPS: [(Op, &str); 31] = [
    (Op::Unknown, ""),
    (Op::Type, "T"),
    (Op::Primitive, "P"),
    (Op::Array, "[]"),
    (Op::Function, "->"),
    (Op::All, "&"),
    (Op::Name, "N"),
    (Op::Captured, "V"),
    (Op::Field, "."),
    (Op::Call, "C"),
    (Op::New, "new"),
    (Op::Apply, "()"),
    (Op::This, "this"),
    (Op::Super, "super"),
    (Op::Element, "E"),
    (Op::Component, "D"),
    (Op::Lambda, "L"),
    (Op::Parameter, "p"),
    (Op::Receiver, "r"),
    (Op::Slot, "S"),
    (Op::Method, "::"),
    (Op::Either, "?"),
    (Op::Operator, "+"),
    (Op::Class, "class"),
    (Op::Argument, "="),
    (Op::Spread, "*"),
    (Op::Object, "$"),
    (Op::Import, "I"),
    (Op::Present, "!"),
    (Op::Narrow, "~"),
    (Op::Member, "#"),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Row {
    pub op: Op,
    pub name: String,
    pub at: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Import {
    /// Name in this file. Empty for a wildcard.
    pub name: String,
    pub path: String,
    pub fixed: bool,
    /// Names that a wildcard leaves out, because the import renames them.
    pub hidden: Vec<String>,
}

impl Import {
    /// Whether this is a wildcard that can give `name`.
    pub fn opens(&self, name: &str) -> bool {
        let name = name.trim_end_matches('$');
        self.name.is_empty() && !self.hidden.iter().any(|h| h == name)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    pub parent: usize,
    /// Type whose body this is, plus one.
    pub owner: usize,
    pub generics: Vec<(String, Vec<usize>)>,
    pub types: Vec<usize>,
    /// Functions and properties outside of classes.
    pub members: Vec<usize>,
    pub imports: Vec<Import>,
    /// Row of a receiver that needs no name.
    pub receiver: usize,
    pub package: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Type {
    pub name: String,
    /// `class`, `interface`, `enum`, `annotation`, `object`, `trait` or `alias`.
    pub kind: String,
    pub place: Place,
    /// Scope of the header, which declares the type parameters.
    pub scope: usize,
    pub supers: Vec<usize>,
    pub members: Vec<usize>,
    pub types: Vec<usize>,
    /// Words such as `static`, `companion` and `case`.
    pub marks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Parameter {
    pub name: String,
    pub ty: usize,
    pub optional: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Member {
    pub name: String,
    /// `method`, `field` or `new`.
    pub kind: String,
    pub place: Place,
    pub scope: usize,
    pub parameters: Vec<Parameter>,
    /// Sizes of the argument lists after the first one, in Scala.
    pub more: Vec<Vec<Parameter>>,
    /// Declared type, or the value that it is inferred from.
    pub result: usize,
    /// Type that an extension belongs to.
    pub receiver: usize,
    pub marks: Vec<String>,
}

impl Member {
    pub fn is(&self, mark: &str) -> bool {
        self.marks.iter().any(|m| m == mark)
    }
}

impl Type {
    pub fn is(&self, mark: &str) -> bool {
        self.marks.iter().any(|m| m == mark)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    pub rows: Vec<Row>,
    pub scopes: Vec<Scope>,
    pub types: Vec<Type>,
    pub members: Vec<Member>,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn each<T>(value: &Value, read: impl Fn(&Value) -> T) -> Vec<T> {
    value.as_array().into_iter().flatten().map(read).collect()
}

fn parameters(value: &Value) -> Vec<Parameter> {
    each(value, |p| Parameter {
        name: text(&p[0]),
        ty: number(&p[1]),
        optional: p[2] == 1,
    })
}

impl Facts {
    pub fn encode(&self) -> Value {
        let list = |parameters: &[Parameter]| -> Value {
            let each = parameters.iter();
            each.map(|p| json!([p.name, p.ty, u8::from(p.optional)]))
                .collect()
        };
        let rows = self.rows.iter().map(|row| {
            let mut all = vec![json!(OPS[row.op as usize].1), json!(row.name)];
            all.extend(row.at.iter().map(|&n| json!(n)));
            Value::Array(Box::new(all))
        });
        let scopes = self.scopes.iter().map(|s| {
            let imports = s
                .imports
                .iter()
                .map(|i| json!([i.name, i.path, u8::from(i.fixed), i.hidden]));
            json!([
                s.parent,
                s.owner,
                s.generics,
                s.types,
                s.members,
                imports.collect::<Vec<_>>(),
                s.receiver,
                s.package
            ])
        });
        let types = self.types.iter().map(|t| {
            json!([
                t.name, t.kind, t.place.0, t.place.1, t.scope, t.supers, t.members, t.types,
                t.marks
            ])
        });
        let members = self.members.iter().map(|m| {
            let more: Vec<_> = m.more.iter().map(|p| list(p)).collect();
            json!([
                m.name,
                m.kind,
                m.place.0,
                m.place.1,
                m.scope,
                list(&m.parameters),
                more,
                m.result,
                m.receiver,
                m.marks
            ])
        });
        json!([
            rows.collect::<Vec<_>>(),
            scopes.collect::<Vec<_>>(),
            types.collect::<Vec<_>>(),
            members.collect::<Vec<_>>()
        ])
    }

    pub fn decode(value: &Value) -> Self {
        let numbers = |value: &Value| each(value, number);
        let words = |value: &Value| each(value, text);
        let ops: HashMap<_, _> = OPS.iter().map(|(op, name)| (*name, *op)).collect();
        Self {
            rows: each(&value[0], |r| Row {
                op: ops
                    .get(r[0].as_str().unwrap_or_default())
                    .copied()
                    .unwrap_or_default(),
                name: text(&r[1]),
                at: r
                    .as_array()
                    .map(|r| r.iter().skip(2).map(number).collect())
                    .unwrap_or_default(),
            }),
            scopes: each(&value[1], |s| Scope {
                parent: number(&s[0]),
                owner: number(&s[1]),
                generics: each(&s[2], |g| (text(&g[0]), numbers(&g[1]))),
                types: numbers(&s[3]),
                members: numbers(&s[4]),
                imports: each(&s[5], |i| Import {
                    name: text(&i[0]),
                    path: text(&i[1]),
                    fixed: i[2] == 1,
                    hidden: each(&i[3], text),
                }),
                receiver: number(&s[6]),
                package: s[7].as_str().map(str::to_owned),
            }),
            types: each(&value[2], |t| Type {
                name: text(&t[0]),
                kind: text(&t[1]),
                place: (number(&t[2]) as u64, number(&t[3]) as u64),
                scope: number(&t[4]),
                supers: numbers(&t[5]),
                members: numbers(&t[6]),
                types: numbers(&t[7]),
                marks: words(&t[8]),
            }),
            members: each(&value[3], |m| Member {
                name: text(&m[0]),
                kind: text(&m[1]),
                place: (number(&m[2]) as u64, number(&m[3]) as u64),
                scope: number(&m[4]),
                parameters: parameters(&m[5]),
                more: each(&m[6], parameters),
                result: number(&m[7]),
                receiver: number(&m[8]),
                marks: words(&m[9]),
            }),
        }
    }
}

type Sites = HashMap<(u64, u64, &'static str, String), Vec<usize>>;

/// State shared by the readers of the three languages.
#[derive(Default)]
pub(crate) struct Builder<'s> {
    pub src: &'s str,
    lines: Vec<usize>,
    /// Places of declarations with that of the name.
    spans: HashMap<Place, Place>,
    pub facts: Facts,
    seen: HashMap<(u8, String, Vec<usize>), usize>,
    pub scope: usize,
    /// Local names with their scope and row.
    pub env: Vec<(String, usize, usize)>,
    sites: Sites,
    /// Names of all local variables. One can be used in front of its declaration.
    pub locals: HashSet<String>,
    /// The reader leaves out sites of local names, so a member can have such a name.
    pub exact: bool,
    runtime: Vec<runtime::Place>,
}

pub(crate) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk())
        .filter(|n| !n.kind().ends_with("comment"))
        .collect()
}

pub(crate) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

/// Whether the node has this keyword as a direct child.
pub(crate) fn has(node: Node<'_>, word: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|n| n.kind() == word);
    found
}

/// Last name of a site, as the extractors write calls, chains and types.
fn last(name: &str) -> &str {
    let (mut depth, mut end) = (0i32, name.len());
    for (at, c) in name.char_indices().rev() {
        match c {
            ')' | ']' | '>' => depth += 1,
            '(' | '[' | '<' => {
                depth -= 1;
                if depth == 0 && !name[..at].trim().is_empty() {
                    end = at;
                }
            }
            '.' | ':' if depth == 0 && !name[at + 1..end].trim().is_empty() => {
                return name[at + 1..end].trim();
            }
            _ => {}
        }
    }
    name[..end].trim()
}

impl<'s> Builder<'s> {
    pub fn new(src: &'s str) -> Self {
        let starts = src.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            src,
            lines: std::iter::once(0).chain(starts).collect(),
            facts: Facts {
                rows: vec![Row::default()],
                scopes: vec![Scope::default()],
                ..Facts::default()
            },
            ..Self::default()
        }
    }

    pub fn text(&self, node: Node<'_>) -> &'s str {
        &self.src[node.byte_range()]
    }

    /// Last name of an expression, as in the name of a site.
    pub fn last(&self, node: Node<'_>) -> &'s str {
        last(self.text(node))
    }

    /// Line from one and column in UTF-16 units.
    pub fn place(&self, node: Node<'_>) -> Place {
        // The parsed text may have fewer line breaks.
        let row = self
            .lines
            .partition_point(|line| *line <= node.start_byte())
            - 1;
        let before = &self.src[self.lines[row]..node.start_byte()];
        let column = if before.is_ascii() {
            before.len()
        } else {
            before.encode_utf16().count()
        };
        (row as u64 + 1, column as u64)
    }

    /// Place of a declaration. Extraction can let it start before or behind its
    /// annotations after a syntax error, so `locate` also needs that of the name.
    pub fn declared(&mut self, node: Node<'_>, name: Option<Node<'_>>) -> Place {
        let place = self.place(node);
        if let Some(name) = name {
            let end = self.place(name);
            self.spans.insert(place, end);
        }
        place
    }

    pub fn row(&mut self, op: Op, name: &str, at: Vec<usize>) -> usize {
        let key = (op as u8, name.to_owned(), at);
        if let Some(&row) = self.seen.get(&key) {
            return row;
        }
        let row = self.reserve();
        self.fill(row, op, name, key.2.clone());
        self.seen.insert(key, row);
        row
    }

    /// A row that others may name before its content is known.
    pub fn reserve(&mut self) -> usize {
        self.facts.rows.push(Row::default());
        self.facts.rows.len() - 1
    }

    pub fn fill(&mut self, row: usize, op: Op, name: &str, at: Vec<usize>) {
        let name = name.to_owned();
        self.facts.rows[row] = Row { op, name, at };
    }

    /// Type written with a full or known name.
    pub fn named(&mut self, name: &str, arguments: Vec<usize>) -> usize {
        let mut at = vec![0];
        at.extend(arguments);
        self.row(Op::Type, name, at)
    }

    /// Enter a site in the order of the extractor, outer calls first.
    pub fn site(&mut self, node: Node<'_>, kind: &'static str, name: &str, row: usize) {
        let place = self.place(node);
        self.site_at(place, kind, name, row);
    }

    pub fn site_at(&mut self, place: Place, kind: &'static str, name: &str, row: usize) {
        let key = (place.0, place.1, kind, name.to_owned());
        self.sites.entry(key).or_default().push(row);
    }

    /// Give a site that is already there another meaning.
    pub fn resite(&mut self, node: Node<'_>, kind: &'static str, name: &str, row: usize) {
        let place = self.place(node);
        let key = (place.0, place.1, kind, name.to_owned());
        if let Some(last) = self.sites.get_mut(&key).and_then(|rows| rows.last_mut()) {
            *last = row;
        }
    }

    pub fn open(&mut self) -> usize {
        self.facts.scopes.push(Scope {
            parent: self.scope,
            ..Scope::default()
        });
        self.facts.scopes.len() - 1
    }

    /// Run in another scope. Local names of the inside end with it.
    pub fn within<T>(&mut self, scope: usize, run: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.scope, scope);
        let known = self.env.len();
        let result = run(self);
        self.env.truncate(known);
        self.scope = outer;
        result
    }

    /// Run with local names that end afterwards.
    pub fn block<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        self.within(self.scope, run)
    }

    pub fn local(&mut self, name: &str, row: usize) {
        self.env.push((name.to_owned(), self.scope, row));
        if !self.locals.contains(name) {
            self.locals.insert(name.to_owned());
        }
    }

    /// Row of a name that is used as a value.
    pub fn value(&mut self, name: &str) -> usize {
        let Some(&(_, outer, row)) = self.env.iter().rev().find(|l| l.0 == name) else {
            return self.row(Op::Name, name, vec![self.scope]);
        };
        let mut scope = self.scope;
        while scope != outer && scope != 0 {
            let entry = &self.facts.scopes[scope];
            if entry.owner != 0 || entry.receiver != 0 {
                return self.row(Op::Captured, name, vec![self.scope, outer, row]);
            }
            scope = entry.parent;
        }
        row
    }

    pub fn declare(&mut self, member: Member, owner: Option<usize>) -> usize {
        let number = self.facts.members.len();
        self.facts.members.push(member);
        match owner {
            Some(owner) => self.facts.types[owner].members.push(number),
            None => self.facts.scopes[self.scope].members.push(number),
        }
        number
    }

    /// Add a type to the current scope or class. Returns its number and the scope
    /// of its body, whose parent is the scope of the header.
    pub fn define(&mut self, mut ty: Type, header: usize) -> (usize, usize) {
        let number = self.facts.types.len();
        ty.scope = header;
        self.facts.types.push(ty);
        match self.facts.scopes[self.scope].owner {
            0 => self.facts.scopes[self.scope].types.push(number),
            owner => self.facts.types[owner - 1].types.push(number),
        }
        let body = self.within(header, |b| b.open());
        self.facts.scopes[body].owner = number + 1;
        (number, body)
    }

    /// Correct the places of declarations that extraction lets start elsewhere.
    fn locate(&mut self, file: &Value) {
        let mut starts: HashMap<&str, Vec<(Place, u64)>> = HashMap::new();
        for node in file["nodes"].as_array().into_iter().flatten() {
            if let (Some(name), Some(line), Some(column), Some(end)) = (
                node["name"].as_str(),
                node["startLine"].as_u64(),
                node["startColumn"].as_u64(),
                node["endLine"].as_u64(),
            ) {
                let name = name.trim_matches('`');
                starts.entry(name).or_default().push(((line, column), end));
            }
        }
        let members = self
            .facts
            .members
            .iter_mut()
            .map(|m| (&m.name, &mut m.place));
        let types = self.facts.types.iter_mut().map(|t| (&t.name, &mut t.place));
        for (name, place) in members.chain(types) {
            let (Some(end), Some(starts)) = (self.spans.get(place), starts.get(name.as_str()))
            else {
                continue;
            };
            if starts.iter().all(|(start, _)| start != place) {
                // A function in a function has no node, and is not the outer one.
                let around = |(start, last): &&(Place, u64)| {
                    start <= end && *last >= end.0 && !self.spans.contains_key(start)
                };
                let around = starts.iter().filter(around).map(|s| s.0);
                *place = around.max().unwrap_or(*place);
            }
        }
    }

    /// Store the tables and link the sites to their rows.
    pub fn finish(mut self, file: &mut Value) {
        self.locate(file);
        let sites = std::mem::take(&mut self.sites);
        let mut used: HashMap<_, usize> = HashMap::new();
        let mut taken = HashSet::new();
        let all = file["unresolvedReferences"].as_array_mut();
        for site in all.into_iter().flatten() {
            let (Some(line), Some(column), Some(name)) = (
                site["line"].as_u64(),
                site["column"].as_u64(),
                site["referenceName"].as_str(),
            ) else {
                continue;
            };
            let kind = match site["referenceKind"].as_str() {
                Some("calls") => "call",
                Some("instantiates") => "new",
                Some("references" | "extends" | "implements") => "type",
                Some("decorates") => "mark",
                Some("function_ref") => "method",
                Some("imports") => "import",
                _ => continue,
            };
            let key = (line, column, kind, last(name).to_owned());
            let Some(rows) = sites.get(&key) else {
                continue;
            };
            let nth = used.entry(key.clone()).or_default();
            // Sites that the extractor repeats all mean the same.
            let at = (*nth).min(rows.len() - 1);
            let row = rows[at];
            *nth += 1;
            if row != 0 {
                site["jvm"] = row.into();
                taken.insert((key, at));
            }
        }
        let mut uses = Uses::new(file);
        let mut rest: Vec<_> = sites.into_iter().collect();
        rest.sort();
        for (key, rows) in rest {
            let kind = match key.2 {
                "call" => "calls",
                "new" => "instantiates",
                "type" => "references",
                "mark" => "decorates",
                "method" => "function_ref",
                "read" => "calls",
                _ => continue,
            };
            for (at, row) in rows.into_iter().enumerate() {
                // The row of a local variable is its type or its first value.
                let local = matches!(key.2, "type" | "mark" | "read")
                    && (last(&self.facts.rows[row].name) != key.3.trim_matches('`')
                        || self.facts.rows[row].op != Op::Import
                            && self.locals.contains(&key.3)
                            && key.3.starts_with(char::is_lowercase)
                            && !(self.exact && self.facts.rows[row].op == Op::Field));
                if row != 0 && !local && !taken.contains(&(key.clone(), at)) {
                    uses.add(kind, &key.3, &[("jvm", row.into())], (key.0, key.1));
                }
            }
        }
        uses.finish(file);
        runtime::record(file, self.runtime);
        file["jvm"] = self.facts.encode();
    }
}

/// Parse a source and hand its root to a reader.
pub(crate) fn read<'s>(
    language: &str,
    src: &'s str,
    run: impl FnOnce(&mut Builder<'s>, Node<'_>),
) -> Option<Builder<'s>> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&codegraph_kernel::grammar_for(language)?)
        .ok()?;
    let mended = match language {
        "kotlin" => crate::resolve::kotlin::mend(src).into(),
        "scala" => crate::resolve::scala::mend(src),
        _ => std::borrow::Cow::Borrowed(src),
    };
    let tree = parser.parse(&*mended, None)?;
    let mut builder = Builder::new(src);
    run(&mut builder, tree.root_node());
    builder.runtime = runtime::find(tree.root_node(), src, language);
    Some(builder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_names_end_with_the_called_name() {
        for (name, own) in [
            ("f", "f"),
            ("a.b", "b"),
            ("a.f(x.y).g().h", "h"),
            ("Map<String, List<A.B>>", "Map"),
            ("a.Outer<T>.Inner<U>", "Inner"),
            ("Type::name", "name"),
            ("f[Int]", "f"),
            ("(x as Foo).run", "run"),
        ] {
            assert_eq!(last(name), own, "{name}");
        }
    }

    #[test]
    fn operations_keep_their_number() {
        for (at, (op, _)) in OPS.iter().enumerate() {
            assert_eq!(*op as usize, at);
        }
    }
}
