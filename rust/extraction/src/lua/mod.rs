// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Functions, types and modules of Lua and Luau, and what they use.
//!
//! One pass reads both dialects and binds each name to its local variable, as the compiler
//! of Lua does. `file["lua"]` keeps for the resolver what is needed to find the table behind
//! a name in another file. All parts are lists, and an item is meant by its position:
//!
//! - `rows`: expressions. Equal ones share a row, and row 0 is unknown. The first item says
//!   what it is: `l` a local variable, `g` a global one, `i` a field, `e` an element, `c` a
//!   call, `m` a call of a method, `f` a function, `t` a table, `o` one of several, `s` a
//!   text, `a` a cast, `n` a later result of a call, `p` a variable of a `for` loop.
//! - `locals`: node, type, rows that it gets, function and position of a parameter, and
//!   whether it is the `self` of a method.
//! - `functions`: node, parameters, `self`, rows of each `return`, types of the results,
//!   names of the type parameters, the function around it, and what expects it.
//! - `tables`: fields as name, row, node and type, the rows without a name, and what
//!   expects it: `a` a parameter of the function in a row, `t` a field of a table, `y` a
//!   type, `i` a field of a row, `e` an element of a table.
//! - `sets`: `a.b = c` as row of `a`, name, row of `c`, node and type.
//! - `globals`: name, row, node and type.
//! - `metas`: arguments of `setmetatable`.
//! - `types`: `n` a type of this file, `d` a class of an annotation, `q` a type of a module,
//!   `g` a type parameter, `t` a table, `f` a function, `u` one of several, `x` all of
//!   several, `y` the type of a row.
//! - `aliases` and `classes`: the types that the file declares.

mod annotations;
mod lex;
mod types;

use crate::files::{FastMap, FastSet};
use crate::value::{json, Value};
use lex::{Comment, Kind, Token};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const DOC_LIMIT: usize = 2000;
const SIGNATURE_LIMIT: usize = 100;
/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 200;

/// Words that end a block.
const ENDS: [&str; 4] = ["end", "else", "elseif", "until"];

const KEYWORDS: &str = " and break do else elseif end false for function if in local nil not \
    or repeat return then true until while ";

/// What every program has. A project that sets one of them gets no links for it.
const STANDARD: &str = " assert collectgarbage dofile error getfenv getmetatable ipairs load \
    loadstring next pairs pcall print rawequal rawget rawlen rawset require select setfenv \
    setmetatable tonumber tostring type typeof unpack xpcall _G _VERSION coroutine debug io \
    math os package string table bit bit32 utf8 buffer vector jit arg ";

fn listed(list: &str, name: &str) -> bool {
    list.match_indices(name)
        .any(|(at, _)| list[..at].ends_with(' ') && list[at + name.len()..].starts_with(' '))
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Row<'s> {
    Unknown,
    Local(usize),
    Global(&'s str),
    Field(usize, &'s str),
    Element(usize),
    Call(usize, Vec<usize>),
    Method(usize, &'s str, Vec<usize>),
    Function(usize),
    Table(usize),
    Either(Vec<usize>),
    Text(&'s str),
    Cast(usize, usize),
    Nth(usize, usize),
    Each(usize, usize),
}

impl Row<'_> {
    fn value(&self) -> Value {
        match self {
            Row::Unknown => json!([]),
            Row::Local(n) => json!(["l", n]),
            Row::Global(name) => json!(["g", name]),
            Row::Field(row, name) => json!(["i", row, name]),
            Row::Element(row) => json!(["e", row]),
            Row::Call(row, args) => json!(["c", row, args]),
            Row::Method(row, name, args) => json!(["m", row, name, args]),
            Row::Function(n) => json!(["f", n]),
            Row::Table(n) => json!(["t", n]),
            Row::Either(rows) => json!(["o", rows]),
            Row::Text(text) => json!(["s", text]),
            Row::Cast(row, ty) => json!(["a", row, ty]),
            Row::Nth(row, n) => json!(["n", row, n]),
            Row::Each(row, n) => json!(["p", row, n]),
        }
    }
}

#[derive(Default)]
struct Local {
    node: Option<usize>,
    ty: usize,
    init: Vec<usize>,
    parameter: Option<(usize, usize)>,
    own: bool,
}

#[derive(Default)]
struct Function<'s> {
    node: Option<usize>,
    parameters: Vec<usize>,
    this: Option<usize>,
    returns: Vec<Vec<usize>>,
    results: Vec<usize>,
    generics: Vec<&'s str>,
    around: usize,
    expected: Value,
}

struct Class<'s> {
    name: &'s str,
    node: usize,
    parents: Vec<usize>,
    fields: Vec<Value>,
    alias: usize,
    /// Whether the variable below belongs to it.
    binds: bool,
    rows: Vec<usize>,
    generics: Vec<&'s str>,
}

/// What the annotations in front of a statement say.
#[derive(Default)]
struct Docs<'s> {
    parameters: Vec<(&'s str, usize)>,
    results: Vec<usize>,
    ty: usize,
    class: Option<usize>,
    generics: Vec<&'s str>,
}

/// The declaration that a function would be the value of.
#[derive(Clone)]
struct Naming<'s> {
    kind: &'static str,
    name: &'s str,
    qualified: String,
    start: usize,
}

struct Site<'s> {
    kind: &'static str,
    row: usize,
    ty: usize,
    name: &'s str,
    at: usize,
    owner: usize,
}

struct Reader<'s> {
    path: &'s str,
    language: &'s str,
    source: &'s str,
    lines: Vec<usize>,
    now: u64,
    tokens: Vec<Token>,
    comments: Vec<Comment>,
    /// The next comment to read.
    comment: usize,
    at: usize,
    clean: bool,
    depth: usize,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    ids: FastSet<String>,
    rows: Vec<Row<'s>>,
    known: FastMap<Row<'s>, usize>,
    visible: Vec<(&'s str, usize)>,
    locals: Vec<Local>,
    functions: Vec<Function<'s>>,
    tables: Vec<Value>,
    sets: Vec<Value>,
    globals: Vec<Value>,
    metas: Vec<Value>,
    types: Vec<Value>,
    aliases: Vec<Value>,
    classes: Vec<Class<'s>>,
    generics: Vec<&'s str>,
    sites: Vec<Site<'s>>,
    owner: usize,
    function: usize,
    docs: Docs<'s>,
    /// The token at which a function has this name.
    naming: Option<(usize, Naming<'s>)>,
    /// What expects the function or table at this token.
    expected: Option<(usize, Value)>,
    /// The same for the next function.
    pending: Value,
    /// What a table in this statement belongs to.
    prefix: String,
}

impl<'s> Reader<'s> {
    fn text(&self, at: usize) -> &'s str {
        let token = self.tokens[at.min(self.tokens.len() - 1)];
        &self.source[token.start..token.end]
    }

    fn token(&self) -> Token {
        self.tokens[self.at]
    }

    fn is(&self, text: &str) -> bool {
        self.ahead(0, text)
    }

    fn ahead(&self, more: usize, text: &str) -> bool {
        let at = self.at + more;
        let sign = |t: &Token| matches!(t.kind, Kind::Name | Kind::Sign);
        self.tokens.get(at).is_some_and(sign) && self.text(at) == text
    }

    fn is_name(&self, more: usize) -> bool {
        let token = self.tokens.get(self.at + more);
        token.is_some_and(|t| t.kind == Kind::Name) && !listed(KEYWORDS, self.text(self.at + more))
    }

    fn next(&mut self) {
        self.at = (self.at + 1).min(self.tokens.len() - 1);
    }

    fn skip(&mut self, text: &str) -> bool {
        let found = self.is(text);
        if found {
            self.next();
        }
        found
    }

    fn expect(&mut self, text: &str) {
        if !self.skip(text) {
            self.fail();
        }
    }

    /// The source is broken at this token.
    fn fail(&mut self) {
        if self.clean && std::env::var_os("LUADEBUG").is_some() {
            let line = self.line(self.token().start);
            eprintln!("BAD {}:{line} {:?}", self.path, self.text(self.at));
        }
        self.clean = false;
    }

    fn name(&mut self) -> Option<(&'s str, usize)> {
        // A field can have the name of a keyword only in broken code.
        if !self.is_name(0) {
            self.fail();
            return None;
        }
        let found = (self.text(self.at), self.token().start);
        self.next();
        Some(found)
    }

    /// End of the token in front.
    fn end(&self) -> usize {
        self.at.checked_sub(1).map_or(0, |at| self.tokens[at].end)
    }

    fn line(&self, at: usize) -> usize {
        self.lines.partition_point(|start| *start <= at)
    }

    fn place(&self, at: usize) -> (usize, usize) {
        let line = self.line(at);
        let text = self
            .source
            .get(self.lines[line - 1]..at)
            .unwrap_or_default();
        let width = if text.is_ascii() {
            text.len()
        } else {
            text.encode_utf16().count()
        };
        (line, width)
    }

    fn row(&mut self, row: Row<'s>) -> usize {
        if let Some(at) = self.known.get(&row) {
            return *at;
        }
        self.rows.push(row.clone());
        self.known.insert(row, self.rows.len() - 1);
        self.rows.len() - 1
    }

    fn declare(&mut self, naming: &Naming<'s>) -> usize {
        let Naming {
            kind,
            name,
            qualified,
            start,
        } = naming;
        let (line, column) = self.place(*start);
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
        let parent = if *kind == "method" { 0 } else { self.owner };
        self.edges
            .push(json!({"source": self.nodes[parent]["id"], "target": id, "kind": "contains"}));
        self.nodes.push(json!({
            "id": id, "kind": *kind, "name": *name, "qualifiedName": qualified.as_str(),
            "filePath": self.path, "language": self.language, "updatedAt": self.now,
            "startLine": line, "endLine": line, "startColumn": column, "endColumn": column,
            "isExported": false,
        }));
        self.nodes.len() - 1
    }

    /// End a node at the token in front.
    fn close(&mut self, node: usize) {
        self.close_at(node, self.end());
    }

    fn close_at(&mut self, node: usize, end: usize) {
        let (line, column) = self.place(end);
        self.nodes[node]["endLine"] = line.into();
        self.nodes[node]["endColumn"] = column.into();
    }

    /// The comment lines right above a place.
    fn doc(&mut self, node: usize, start: usize) {
        let mut line = self.line(start);
        let mut found = Vec::new();
        let before = self.comments.partition_point(|c| c.end <= start);
        for comment in self.comments[..before].iter().rev() {
            if self.line(comment.end) + 1 != line {
                break;
            }
            line = self.line(comment.start);
            // Not one behind code.
            if !self.source[self.lines[line - 1]..comment.start]
                .trim()
                .is_empty()
            {
                break;
            }
            let text = &self.source[comment.start..comment.end];
            let text = text.trim_start_matches("--").trim_start_matches(['-', '=']);
            let text = text.trim_start_matches('[').trim_start_matches('[');
            found.push(text.trim_end_matches([']', '=', '-']).trim());
        }
        if !found.is_empty() {
            found.reverse();
            let text: String = found.join("\n").chars().take(DOC_LIMIT).collect();
            self.nodes[node]["docstring"] = text.into();
        }
    }

    fn short(text: &str) -> String {
        let mut out: String = text.chars().take(SIGNATURE_LIMIT).collect();
        if out.len() < text.len() {
            out.push_str("...");
        }
        out
    }

    fn site(&mut self, kind: &'static str, row: usize, name: &'s str, at: usize) -> usize {
        self.sites.push(Site {
            kind,
            row,
            ty: 0,
            name,
            at,
            owner: self.owner,
        });
        self.sites.len() - 1
    }

    fn local(&mut self, name: &'s str, ty: usize) -> usize {
        self.locals.push(Local {
            ty,
            ..Local::default()
        });
        self.visible.push((name, self.locals.len() - 1));
        self.locals.len() - 1
    }

    fn qualified(&self, name: &str) -> String {
        match self.nodes[self.owner]["qualifiedName"].as_str() {
            Some(own) if self.owner > 0 => format!("{own}::{name}"),
            _ => name.to_owned(),
        }
    }

    // --- statements ---

    fn block(&mut self) {
        let (seen, generics) = (self.visible.len(), self.generics.len());
        self.open_block();
        self.visible.truncate(seen);
        self.generics.truncate(generics);
    }

    /// A block whose names stay visible, for the condition of `repeat`.
    fn open_block(&mut self) {
        self.depth += 1;
        loop {
            let text = self.text(self.at);
            if self.token().kind == Kind::End {
                break;
            }
            if self.token().kind == Kind::Name && ENDS.contains(&text) {
                if self.depth > 1 {
                    break;
                }
                self.fail();
                self.next();
                continue;
            }
            let before = self.at;
            if self.depth < DEPTH {
                self.statement();
            }
            if self.at == before {
                self.fail();
                self.next();
            }
        }
        self.depth -= 1;
    }

    fn statement(&mut self) {
        self.docs = self.annotations();
        self.prefix.clear();
        if self.skip(";") {
            return;
        }
        if self.is("::") && self.is_name(1) && self.ahead(2, "::") {
            self.at += 3;
            return;
        }
        // Attributes of Luau.
        self.attributes();
        let start = self.token().start;
        if self.token().kind != Kind::Name {
            return self.expression_statement();
        }
        match self.text(self.at) {
            "local" => {
                self.next();
                while self.is("@") {
                    self.at += 2;
                }
                if self.skip("function") {
                    self.local_function(start);
                } else {
                    self.local_statement(start);
                }
            }
            "const" if self.ahead(1, "function") => {
                self.at += 2;
                self.local_function(start);
            }
            "const" if self.is_name(1) => {
                self.next();
                self.local_statement(start);
            }
            "global" if self.ahead(1, "function") => {
                self.next();
                self.function_statement(start);
            }
            "function" => self.function_statement(start),
            "if" => {
                self.next();
                let seen = self.condition();
                self.expect("then");
                self.block();
                self.visible.truncate(seen);
                loop {
                    if self.skip("elseif") {
                        let seen = self.condition();
                        self.expect("then");
                        self.block();
                        self.visible.truncate(seen);
                    } else if self.skip("else") {
                        self.block();
                    } else {
                        break;
                    }
                }
                self.expect("end");
            }
            "while" => {
                self.next();
                let seen = self.condition();
                self.expect("do");
                self.block();
                self.expect("end");
                self.visible.truncate(seen);
            }
            "do" => {
                self.next();
                self.block();
                self.expect("end");
            }
            "repeat" => {
                self.next();
                let seen = self.visible.len();
                self.open_block();
                self.expect("until");
                self.expression();
                self.visible.truncate(seen);
            }
            "for" => self.for_statement(),
            "return" => {
                self.next();
                let mut rows = Vec::new();
                let done = |s: &Self| {
                    let word = s.token().kind == Kind::Name && ENDS.contains(&s.text(s.at));
                    s.is(";") || s.token().kind == Kind::End || word
                };
                if !done(self) {
                    let ty = self.docs.ty;
                    rows = self.expressions();
                    if ty > 0 && !rows.is_empty() {
                        rows[0] = self.row(Row::Cast(rows[0], ty));
                    }
                }
                self.functions[self.function].returns.push(rows);
            }
            "break" => self.next(),
            "goto" if self.is_name(1) => self.at += 2,
            "continue" if !self.continues() => self.next(),
            "type" if self.is_name(1) || self.ahead(1, "function") => self.type_statement(start),
            "export" if self.ahead(1, "type") => {
                self.next();
                self.type_statement(start);
            }
            "export" => {
                self.next();
                self.statement();
            }
            _ => self.expression_statement(),
        }
    }

    /// Whether the word is the start of an expression or an assignment.
    fn continues(&self) -> bool {
        let next = self.at + 1;
        let kind = self.tokens[next.min(self.tokens.len() - 1)].kind;
        kind == Kind::Text
            || kind == Kind::Sign && !matches!(self.text(next), ";" | "::" | "@" | "}" | ")")
    }

    fn attributes(&mut self) {
        while self.is("@") {
            self.next();
            if self.skip("[") {
                while !self.is("]") && self.token().kind != Kind::End {
                    self.next();
                }
            }
            self.next();
        }
    }

    /// The condition of `if` and `while`, which can declare variables: `if local a = b then`.
    /// Gives the number of names that were visible before.
    fn condition(&mut self) -> usize {
        let seen = self.visible.len();
        if !(self.is("local") || self.is("const") && self.is_name(1)) {
            self.expression();
            return seen;
        }
        self.next();
        let mut names = Vec::new();
        while let Some((name, _)) = self.name() {
            let ty = if self.skip(":") { self.ty() } else { 0 };
            names.push((name, ty));
            if !self.skip(",") {
                break;
            }
        }
        self.expect("=");
        let mut rows = self.expressions();
        self.spread(&mut rows, names.len());
        for (at, (name, ty)) in names.into_iter().enumerate() {
            let local = self.local(name, ty);
            let row = rows.get(at).copied().filter(|row| *row > 0);
            self.locals[local].init.extend(row);
        }
        if self.skip("in") {
            self.expression();
        }
        seen
    }

    fn local_function(&mut self, start: usize) {
        let Some((name, _)) = self.name() else {
            return;
        };
        let local = self.local(name, 0);
        let naming = Naming {
            kind: "function",
            name,
            qualified: self.qualified(name),
            start,
        };
        let function = self.function(Some(naming), None);
        self.locals[local].node = self.functions[function].node;
        let row = self.row(Row::Function(function));
        self.locals[local].init.push(row);
    }

    fn local_statement(&mut self, start: usize) {
        let docs = std::mem::take(&mut self.docs);
        let mut names = Vec::new();
        loop {
            let Some((name, at)) = self.name() else {
                break;
            };
            if self.is("<") && self.is_name(1) && self.ahead(2, ">") {
                self.at += 3;
            }
            let ty = if self.skip(":") { self.ty() } else { 0 };
            names.push((name, at, ty));
            if !self.skip(",") {
                break;
            }
        }
        let top = self.function == 0 && self.owner == 0;
        self.docs = Docs {
            parameters: docs.parameters,
            results: docs.results,
            generics: docs.generics,
            ..Docs::default()
        };
        let mut rows = Vec::new();
        let from = self.token().start;
        if self.skip("=") {
            let namings = names.iter().map(|(name, at, _)| Naming {
                kind: "function",
                name,
                qualified: self.qualified(name),
                start: if names.len() == 1 { start } else { *at },
            });
            let namings: Vec<_> = namings.collect();
            let ty = match names.first() {
                Some((_, _, ty)) if *ty > 0 => *ty,
                _ => docs.ty,
            };
            if ty > 0 {
                self.expected = Some((self.at, json!(["y", ty])));
            }
            rows = self.values(&namings, names.len());
        }
        let trailing = self.trailing();
        let several = names.len() > 1;
        for (at, (name, start, mut ty)) in names.into_iter().enumerate() {
            let doc = if docs.ty > 0 { docs.ty } else { trailing };
            if ty == 0 && at == 0 {
                ty = doc;
            }
            let row = rows.get(at).copied().unwrap_or_default();
            let local = self.local(name, ty);
            self.locals[local].init.extend((row > 0).then_some(row));
            if let Row::Function(function) = self.rows[row] {
                self.locals[local].node = self.functions[function].node;
            } else if top {
                let node = self.declare(&Naming {
                    kind: "variable",
                    name,
                    qualified: name.to_owned(),
                    start,
                });
                self.close_at(node, start + name.len());
                self.doc(node, start);
                if from < self.end() && !several {
                    let text = &self.source[from + 1..self.end()];
                    self.nodes[node]["signature"] =
                        format!("= {}", Self::short(text.trim())).into();
                }
            }
            let class = docs.class.filter(|class| at == 0 && self.classes[*class].binds);
            if let Some(class) = class {
                self.bind(class, Row::Local(local));
                self.locals[local].ty = self.class_type(class);
            }
        }
    }

    fn bind(&mut self, class: usize, row: Row<'s>) {
        let row = self.row(row);
        self.classes[class].rows.push(row);
    }

    fn function_statement(&mut self, start: usize) {
        self.next();
        let Some((name, at)) = self.name() else {
            return;
        };
        let mut row = self.variable(name);
        if !self.is(".") && !self.is(":") {
            let naming = Naming {
                kind: "function",
                name,
                qualified: self.qualified(name),
                start,
            };
            let function = self.function(Some(naming), None);
            let value = self.row(Row::Function(function));
            self.assign(row, value, 0);
            return;
        }
        self.site("references", row, name, at);
        let mut path = name.to_owned();
        while self.is(".") || self.is(":") {
            let method = self.is(":");
            self.next();
            let Some((name, at)) = self.name() else {
                return;
            };
            if method || !(self.is(".") || self.is(":")) {
                let naming = Naming {
                    kind: "method",
                    name,
                    qualified: format!("{path}::{name}"),
                    start,
                };
                let function = self.function(Some(naming), method.then_some(row));
                let value = self.row(Row::Function(function));
                let node = self.functions[function].node;
                self.sets.push(json!([row, name, value, node, 0]));
                return;
            }
            row = self.row(Row::Field(row, name));
            self.site("references", row, name, at);
            path = format!("{path}.{name}");
        }
    }

    fn for_statement(&mut self) {
        self.next();
        let mut names = Vec::new();
        while let Some((name, _)) = self.name() {
            let ty = if self.skip(":") { self.ty() } else { 0 };
            names.push((name, ty));
            if !self.skip(",") {
                break;
            }
        }
        let numeric = self.skip("=");
        if !numeric {
            self.expect("in");
        }
        let rows = self.expressions();
        self.expect("do");
        let seen = self.visible.len();
        for (at, (name, ty)) in names.into_iter().enumerate() {
            let local = self.local(name, ty);
            if !numeric && rows.first().is_some_and(|r| *r > 0) {
                let row = self.row(Row::Each(rows[0], at));
                self.locals[local].init.push(row);
            }
        }
        self.block();
        self.expect("end");
        self.visible.truncate(seen);
    }

    fn expression_statement(&mut self) {
        let docs = std::mem::take(&mut self.docs);
        let start = self.token().start;
        let mut targets = Vec::new();
        loop {
            let (row, site) = self.suffixed();
            targets.push((row, site));
            if !self.skip(",") {
                break;
            }
        }
        let change = self.token().kind == Kind::Sign
            && self.text(self.at).len() > 1
            && self.text(self.at).ends_with('=')
            && !matches!(self.text(self.at), "==" | "~=" | "<=" | ">=" | "!=");
        if change {
            self.next();
            self.expression();
            return;
        }
        if !self.skip("=") {
            let call = matches!(self.rows[targets[0].0], Row::Call(..) | Row::Method(..));
            if !call && targets[0].1.is_some() || targets.len() > 1 {
                self.fail();
            }
            return;
        }
        self.docs = Docs {
            parameters: docs.parameters,
            results: docs.results,
            generics: docs.generics,
            ..Docs::default()
        };
        let namings: Vec<_> = targets
            .iter()
            .map(|(row, site)| self.naming_of(*row, site.map_or(start, |s| self.sites[s].at)))
            .collect();
        let known: Vec<_> = namings
            .iter()
            .map(|n| {
                n.clone().unwrap_or(Naming {
                    kind: "",
                    name: "",
                    qualified: String::new(),
                    start,
                })
            })
            .collect();
        let mut known = known;
        if known.len() == 1 {
            known[0].start = start;
        }
        self.expected = if docs.ty > 0 {
            Some((self.at, json!(["y", docs.ty])))
        } else if let Row::Field(base, name) = self.rows[targets[0].0] {
            Some((self.at, json!(["i", base, name])))
        } else {
            None
        };
        let rows = self.values(&known, targets.len());
        let trailing = self.trailing();
        for (at, (row, site)) in targets.into_iter().enumerate() {
            let value = rows.get(at).copied().unwrap_or_default();
            // The name is a declaration here and not a use.
            if let Some(site) = site {
                self.sites[site].row = 0;
            }
            let mut ty = 0;
            if at == 0 {
                ty = if docs.ty > 0 { docs.ty } else { trailing };
                let class = docs.class.filter(|class| self.classes[*class].binds);
                if let Some(class) = class {
                    ty = self.class_type(class);
                    self.classes[class].rows.push(row);
                }
            }
            self.assign(row, value, ty);
        }
    }

    fn assign(&mut self, target: usize, value: usize, ty: usize) {
        let node = match self.rows[value] {
            Row::Function(function) => self.functions[function].node,
            _ => None,
        };
        match self.rows[target].clone() {
            Row::Local(local) => {
                let local = &mut self.locals[local];
                if local.node.is_none() && local.init.is_empty() && local.parameter.is_none() {
                    local.node = node;
                }
                if value > 0 && !local.init.contains(&value) {
                    local.init.push(value);
                }
                if local.ty == 0 {
                    local.ty = ty;
                }
            }
            Row::Global(name) => self.globals.push(json!([name, value, node, ty])),
            Row::Field(base, name) => self.sets.push(json!([base, name, value, node, ty])),
            _ => {}
        }
    }

    fn naming_of(&self, row: usize, start: usize) -> Option<Naming<'s>> {
        let (kind, name, qualified) = match self.rows[row] {
            Row::Global(name) => ("function", name, name.to_owned()),
            Row::Local(local) => {
                let name = self.visible.iter().rfind(|(_, l)| *l == local)?.0;
                ("function", name, self.qualified(name))
            }
            Row::Field(base, name) => {
                let path = self.path_of(base);
                ("method", name, format!("{path}::{name}"))
            }
            _ => return None,
        };
        Some(Naming {
            kind,
            name,
            qualified,
            start,
        })
    }

    fn path_of(&self, row: usize) -> String {
        match self.rows[row] {
            Row::Global(name) => name.to_owned(),
            Row::Local(local) if self.locals[local].own => "self".into(),
            Row::Local(local) => {
                let mut all = self.visible.iter();
                all.rfind(|(_, l)| *l == local)
                    .map_or_else(String::new, |(name, _)| (*name).to_owned())
            }
            Row::Field(base, name) => format!("{}.{name}", self.path_of(base)),
            _ => String::new(),
        }
    }

    // --- expressions ---

    /// Values of an assignment to `count` places.
    fn values(&mut self, namings: &[Naming<'s>], count: usize) -> Vec<usize> {
        let mut rows = Vec::new();
        loop {
            let naming = namings.get(rows.len()).filter(|n| !n.kind.is_empty());
            self.prefix = naming.map_or_else(String::new, |n| n.qualified.clone());
            self.naming = naming.map(|n| (self.at, n.clone()));
            let row = self.expression();
            self.naming = None;
            rows.push(row);
            if !self.skip(",") {
                break;
            }
        }
        self.prefix.clear();
        self.spread(&mut rows, count);
        rows
    }

    /// The last call gives all the values that are missing.
    fn spread(&mut self, rows: &mut Vec<usize>, count: usize) {
        let last = rows.last().copied().unwrap_or_default();
        let from = rows.len();
        if matches!(self.rows[last], Row::Call(..) | Row::Method(..)) {
            for more in from..count {
                let row = self.row(Row::Nth(last, more + 1 - from));
                rows.push(row);
            }
        }
    }

    fn expressions(&mut self) -> Vec<usize> {
        let mut rows = vec![self.expression()];
        while self.skip(",") {
            rows.push(self.expression());
        }
        rows
    }

    fn expression(&mut self) -> usize {
        self.depth += 1;
        let row = if self.depth < DEPTH {
            self.binary(0)
        } else {
            self.fail();
            self.next();
            0
        };
        self.depth -= 1;
        row
    }

    fn operator(&self) -> Option<(u8, usize)> {
        let token = self.token();
        if !matches!(token.kind, Kind::Sign | Kind::Name) {
            return None;
        }
        let twice = |s: &str| {
            self.ahead(1, s) && self.tokens[self.at + 1].start == token.end
        };
        Some(match self.text(self.at) {
            "or" | "||" => (1, 1),
            "and" | "&&" => (2, 1),
            "<" if twice("<") => (7, 2),
            ">" if twice(">") => (7, 2),
            "<" | ">" | "<=" | ">=" | "~=" | "!=" | "==" => (3, 1),
            "|" => (4, 1),
            "~" => (5, 1),
            "&" => (6, 1),
            ".." => (8, 1),
            "+" | "-" => (9, 1),
            "*" | "/" | "//" | "%" => (10, 1),
            "^" => (12, 1),
            _ => return None,
        })
    }

    fn binary(&mut self, least: u8) -> usize {
        let mut row = self.unary();
        while let Some((level, width)) = self.operator().filter(|(level, _)| *level > least) {
            self.at += width;
            self.depth += 1;
            let right = if self.depth < DEPTH {
                self.binary(level)
            } else {
                self.fail();
                0
            };
            self.depth -= 1;
            row = match level {
                1 if row > 0 && right > 0 && row != right => {
                    let mut all = match &self.rows[row] {
                        Row::Either(rows) => rows.clone(),
                        _ => vec![row],
                    };
                    all.push(right);
                    self.row(Row::Either(all))
                }
                1 => row.max(right),
                2 => right,
                _ => 0,
            };
        }
        row
    }

    fn unary(&mut self) -> usize {
        let mut plain = true;
        while self.is("not") || self.is("-") || self.is("#") || self.is("~") {
            self.next();
            plain = false;
        }
        let row = self.simple();
        if plain {
            row
        } else {
            0
        }
    }

    fn simple(&mut self) -> usize {
        let token = self.token();
        let mut row = match token.kind {
            Kind::Number => {
                self.next();
                0
            }
            Kind::Open => {
                while matches!(self.token().kind, Kind::Open | Kind::Middle) {
                    self.next();
                    self.expression();
                }
                if self.token().kind == Kind::Close {
                    self.next();
                } else {
                    self.fail();
                }
                0
            }
            Kind::Text => {
                let text = self.string();
                self.row(Row::Text(text))
            }
            Kind::Name if matches!(self.text(self.at), "nil" | "true" | "false") => {
                self.next();
                0
            }
            Kind::Name if self.is("if") => self.choice(),
            _ if self.is("function") || self.is("@") => {
                let naming = self.naming.take().filter(|(at, _)| *at == self.at);
                let expected = self.expected.take().filter(|(at, _)| *at == self.at);
                self.attributes();
                self.expect("function");
                self.pending = expected.map_or(Value::Null, |(_, e)| e);
                let function = self.function(naming.map(|(_, n)| n), None);
                self.row(Row::Function(function))
            }
            Kind::Sign if self.is("...") => {
                self.next();
                0
            }
            Kind::Sign if self.is("{") => {
                let table = self.table();
                self.row(Row::Table(table))
            }
            _ => self.suffixed().0,
        };
        while self.is("::") && !(self.is_name(1) && self.ahead(2, "::")) {
            self.next();
            let ty = self.ty();
            row = self.row(Row::Cast(row, ty));
        }
        if let Some(ty) = self.cast_comment() {
            row = self.row(Row::Cast(row, ty));
        }
        row
    }

    /// The content of the text at the current token.
    fn string(&mut self) -> &'s str {
        let text = self.text(self.at);
        self.next();
        if text.starts_with('[') {
            let level = 2 + text[1..].find('[').unwrap_or_default();
            let end = text.len().saturating_sub(level);
            return text.get(level..end).unwrap_or_default();
        }
        text.get(1..text.len().saturating_sub(1))
            .unwrap_or_default()
    }

    fn choice(&mut self) -> usize {
        let mut rows = Vec::new();
        while self.skip("if") || self.skip("elseif") {
            let seen = self.condition();
            self.expect("then");
            rows.push(self.expression());
            self.visible.truncate(seen);
        }
        self.expect("else");
        rows.push(self.expression());
        rows.retain(|r| *r > 0);
        match rows[..] {
            [] => 0,
            [one] => one,
            _ => self.row(Row::Either(rows)),
        }
    }

    fn variable(&mut self, name: &'s str) -> usize {
        let local = self.visible.iter().rfind(|(own, _)| *own == name);
        match local {
            Some((_, local)) => self.row(Row::Local(*local)),
            None => self.row(Row::Global(name)),
        }
    }

    /// A name with all that follows it, and the site of its last part.
    fn suffixed(&mut self) -> (usize, Option<usize>) {
        let start = self.token().start;
        let mut site = None;
        let mut row = if self.skip("(") {
            let row = self.expression();
            self.expect(")");
            row
        } else if let Some((name, at)) = self.is_name(0).then(|| self.name()).flatten() {
            let row = self.variable(name);
            site = Some(self.site("references", row, name, at));
            row
        } else {
            self.fail();
            return (0, None);
        };
        loop {
            if self.skip(".") {
                let Some((name, at)) = self.name() else {
                    break;
                };
                row = self.row(Row::Field(row, name));
                site = Some(self.site("references", row, name, at));
            } else if self.skip("[") {
                let key = (self.token().kind == Kind::Text && self.ahead(1, "]"))
                    .then(|| self.text(self.at));
                let value = self.expression();
                self.expect("]");
                site = None;
                row = match (key, &self.rows[value]) {
                    (Some(_), Row::Text(name)) => {
                        let name = *name;
                        self.row(Row::Field(row, name))
                    }
                    _ => self.row(Row::Element(row)),
                };
            } else if self.is(":") && self.is_name(1) {
                self.next();
                let Some((name, at)) = self.name() else {
                    break;
                };
                self.type_arguments();
                let field = self.row(Row::Field(row, name));
                self.site("calls", field, name, at);
                let args = self.arguments(field, true);
                row = self.row(Row::Method(row, name, args));
                site = None;
            } else if self.starts_arguments() {
                self.type_arguments();
                let args = self.arguments(row, false);
                if let Some(site) = site.take() {
                    self.sites[site].kind = "calls";
                }
                row = self.call(row, args, start);
            } else {
                return (row, site);
            }
        }
        (row, site)
    }

    /// `f<<T>>(x)`
    fn type_arguments(&mut self) {
        if self.is("<") && self.ahead(1, "<") {
            self.at += 2;
            while !self.is(">") && self.token().kind != Kind::End {
                let before = self.at;
                self.ty();
                self.skip(",");
                if before == self.at {
                    break;
                }
            }
            self.expect(">");
            self.expect(">");
        }
    }

    fn starts_arguments(&self) -> bool {
        self.is("(")
            || self.is("{")
            || self.token().kind == Kind::Text
            || self.token().kind == Kind::Open
            || self.is("<") && self.ahead(1, "<") && {
                let next = self.tokens[self.at + 1];
                // `a << b` has a value behind it and no list in `<< >>`.
                self.language == "luau" && next.start == self.token().end && self.closes_types()
            }
    }

    fn closes_types(&self) -> bool {
        let mut at = self.at + 2;
        while at + 2 < self.tokens.len() && at < self.at + 60 {
            if self.text(at) == ">" && self.text(at + 1) == ">" {
                return self.text(at + 2) == "(";
            }
            at += 1;
        }
        false
    }

    fn arguments(&mut self, function: usize, method: bool) -> Vec<usize> {
        let expected = |at: usize| json!(["a", function, at, method]);
        self.expected = Some((self.at, expected(0)));
        if matches!(self.token().kind, Kind::Text | Kind::Open) || self.is("{") {
            return vec![self.simple()];
        }
        if !self.skip("(") {
            self.fail();
            return Vec::new();
        }
        let mut rows = Vec::new();
        while !self.is(")") && self.token().kind != Kind::End {
            let before = self.at;
            self.expected = Some((self.at, expected(rows.len())));
            rows.push(self.expression());
            if !self.skip(",") || before == self.at {
                break;
            }
        }
        self.expect(")");
        rows
    }

    fn call(&mut self, function: usize, args: Vec<usize>, start: usize) -> usize {
        let mut function = function;
        let name = match self.rows[function] {
            Row::Global(name) => name,
            // A function that loads modules in another way, under the usual name.
            Row::Local(local) if matches!(args[..], [one] if matches!(self.rows[one], Row::Text(_))) => {
                let named = self.visible.iter().rfind(|(_, l)| *l == local);
                if named.is_none_or(|(name, _)| *name != "require") {
                    return self.row(Row::Call(function, args));
                }
                function = self.row(Row::Global("require"));
                "require"
            }
            _ => return self.row(Row::Call(function, args)),
        };
        if name == "setmetatable" && args.len() == 2 {
            self.metas.push(json!([args[0], args[1], self.function]));
        }
        let required = match args[..] {
            [module] if name == "require" => module,
            [called, module] if name == "pcall" && self.rows[called] == Row::Global("require") => {
                module
            }
            _ => 0,
        };
        let row = self.row(Row::Call(function, args));
        let module = match &self.rows[required] {
            Row::Text(text) => *text,
            Row::Field(_, name) => name,
            Row::Method(_, _, args) => match args.first().map(|a| &self.rows[*a]) {
                Some(Row::Text(name)) => name,
                _ => return row,
            },
            Row::Local(_) | Row::Element(_) => {
                self.site("imports", required, "", start);
                return row;
            }
            _ => return row,
        };
        if module.is_empty() || module.contains('\n') {
            return row;
        }
        let node = self.declare(&Naming {
            kind: "import",
            name: module,
            qualified: self.qualified(module),
            start,
        });
        self.close(node);
        self.nodes[node]["signature"] = Self::short(&self.source[start..self.end()]).into();
        self.site("imports", required, module, start);
        row
    }

    fn table(&mut self) -> usize {
        let own = self.naming.take().filter(|(at, _)| *at == self.at);
        let prefix = own.map_or_else(|| self.prefix.clone(), |(_, n)| n.qualified);
        let expected = self.expected.take().filter(|(at, _)| *at == self.at);
        let expected = expected.map_or(Value::Null, |(_, e)| e);
        // Inner tables have this number, so it is taken before they are read.
        let id = self.tables.len();
        self.tables.push(Value::Null);
        self.next();
        let (mut fields, mut items) = (Vec::new(), Vec::new());
        while !self.is("}") && self.token().kind != Kind::End {
            let before = self.at;
            let docs = self.annotations();
            let name = if self.is_name(0) && self.ahead(1, "=") {
                let name = self.text(self.at);
                self.at += 2;
                Some(name)
            } else if self.is("[") {
                self.next();
                let row = self.expression();
                self.expect("]");
                self.expect("=");
                match self.rows[row] {
                    Row::Text(name) => Some(name),
                    _ => None,
                }
            } else {
                self.expected = Some((self.at, json!(["e", id])));
                items.push(self.expression());
                if !self.skip(",") && !self.skip(";") || self.at == before {
                    break;
                }
                continue;
            };
            let ty = docs.ty;
            self.docs = docs;
            let known = name.filter(|n| !n.is_empty() && !n.contains(char::is_whitespace));
            let qualified = match known {
                Some(name) if prefix.is_empty() => name.to_owned(),
                Some(name) => format!("{prefix}::{name}"),
                None => prefix.clone(),
            };
            let outer = std::mem::replace(&mut self.prefix, qualified.clone());
            self.naming = known.map(|name| {
                let naming = Naming {
                    kind: "method",
                    name,
                    qualified,
                    start: self.tokens[before].start,
                };
                (self.at, naming)
            });
            self.expected = known.map(|name| {
                let context = if ty > 0 {
                    json!(["y", ty])
                } else {
                    json!(["t", id, name])
                };
                (self.at, context)
            });
            let value = self.expression();
            self.naming = None;
            self.prefix = outer;
            match name {
                Some(name) => {
                    let node = match self.rows[value] {
                        Row::Function(function) => self.functions[function].node,
                        _ => None,
                    };
                    fields.push(json!([name, value, node, ty]));
                }
                None => items.push(value),
            }
            if !self.skip(",") && !self.skip(";") || self.at == before {
                break;
            }
        }
        if !self.skip("}") {
            self.fail();
        }
        items.retain(|r| *r > 0);
        self.tables[id] = json!([fields, items, expected]);
        id
    }

    /// A function from its type parameters on. `this` is the receiver of a method.
    fn function(&mut self, naming: Option<Naming<'s>>, this: Option<usize>) -> usize {
        let docs = std::mem::take(&mut self.docs);
        let (seen, generics) = (self.visible.len(), self.generics.len());
        let id = self.functions.len();
        self.functions.push(Function {
            around: self.function,
            expected: std::mem::take(&mut self.pending),
            ..Function::default()
        });
        let node = naming.map(|naming| {
            let node = self.declare(&naming);
            self.doc(node, naming.start);
            node
        });
        self.functions[id].node = node;
        let owner = self.owner;
        self.owner = node.unwrap_or(owner);
        self.generic_names();
        self.generics.extend(&docs.generics);
        let from = self.token().start;
        self.expect("(");
        if let Some(row) = this {
            let local = self.local("self", 0);
            self.locals[local].init.push(row);
            self.locals[local].own = true;
            self.functions[id].this = Some(local);
        }
        while self.is_name(0) || self.is("...") {
            if self.skip("...") {
                if self.skip(":") {
                    self.ty();
                }
                break;
            }
            let Some((name, _)) = self.name() else {
                break;
            };
            let mut ty = if self.skip(":") { self.ty() } else { 0 };
            if ty == 0 {
                let doc = docs.parameters.iter().find(|(own, _)| *own == name);
                ty = doc.map_or(0, |(_, ty)| *ty);
            }
            let local = self.local(name, ty);
            let at = self.functions[id].parameters.len();
            self.locals[local].parameter = Some((id, at));
            self.functions[id].parameters.push(local);
            if !self.skip(",") {
                break;
            }
        }
        self.expect(")");
        self.functions[id].results = if self.skip(":") {
            self.results()
        } else {
            docs.results
        };
        if let Some(node) = node {
            let text = &self.source[from..self.end().max(from)];
            self.nodes[node]["signature"] = Self::short(text).into();
        }
        let named: Vec<_> = self.generics[generics..].to_vec();
        self.functions[id].generics = named;
        let around = std::mem::replace(&mut self.function, id);
        let prefix = std::mem::take(&mut self.prefix);
        self.naming = None;
        self.block();
        self.expect("end");
        self.prefix = prefix;
        self.function = around;
        self.owner = owner;
        self.visible.truncate(seen);
        self.generics.truncate(generics);
        if let Some(node) = node {
            self.close(node);
        }
        id
    }

    // --- result ---

    fn uses(&self) -> Vec<Value> {
        let set: FastSet<&str> = self.globals.iter().filter_map(|g| g[0].as_str()).collect();
        let mut standard = vec![false; self.rows.len()];
        // A row comes after the rows that it is made of.
        for (at, row) in self.rows.iter().enumerate() {
            standard[at] = match row {
                Row::Unknown | Row::Text(_) => true,
                Row::Global(name) => listed(STANDARD, name) && !set.contains(name),
                Row::Field(base, _) => standard[*base],
                Row::Local(local) => {
                    let local = &self.locals[*local];
                    let typed = local.ty > 0 || !local.init.is_empty() || local.node.is_some();
                    // The call around can say what a parameter is.
                    let given = local.parameter.is_some_and(|(function, _)| {
                        !self.functions[function].expected.is_null()
                    });
                    !typed && !given
                }
                _ => false,
            };
        }
        let mut known: FastMap<(&str, usize, usize, &str), usize> = FastMap::default();
        let mut seen: FastSet<(usize, usize, usize)> = FastSet::default();
        let mut out: Vec<(Value, Vec<Value>, usize)> = Vec::new();
        for site in &self.sites {
            // `self` alone declares nothing.
            if site.ty == 0
                && (site.row == 0 || site.kind != "imports" && standard[site.row]) {
                continue;
            }
            let next = out.len();
            let key = (site.kind, site.row, site.ty, site.name);
            let at = *known.entry(key).or_insert(next);
            let (line, column) = self.place(site.at);
            let id = &self.nodes[site.owner]["id"];
            if at == next {
                let mut value = json!({
                    "fromNodeId": id, "referenceName": site.name, "referenceKind": site.kind,
                    "line": line, "column": column,
                });
                if site.ty > 0 {
                    value["type"] = site.ty.into();
                } else {
                    value["row"] = site.row.into();
                }
                out.push((value, Vec::new(), usize::MAX));
            }
            if !seen.insert((at, site.owner, line)) {
                continue;
            }
            let (_, places, latest) = &mut out[at];
            if *latest != site.owner {
                places.push(id.clone());
                *latest = site.owner;
            }
            places.extend([line.into(), column.into()]);
        }
        let done = out.into_iter().map(|(mut value, places, _)| {
            value["at"] = places.into();
            value
        });
        done.collect()
    }

    fn facts(self) -> Value {
        let rows: Vec<_> = self.rows.iter().map(Row::value).collect();
        let locals = self.locals.into_iter().map(|l| {
            let place = l.parameter.map(|(f, at)| json!([f, at]));
            json!([l.node, l.ty, l.init, place, l.own])
        });
        let functions = self.functions.into_iter().map(|f| {
            json!([
                f.node,
                f.parameters,
                f.this,
                f.returns,
                f.results,
                f.generics,
                f.around,
                f.expected
            ])
        });
        let classes = self.classes.into_iter().map(|c| {
            json!([c.name, c.node, c.parents, c.fields, c.alias, c.rows, c.generics])
        });
        json!({
            "rows": rows, "locals": locals.collect::<Vec<_>>(),
            "functions": functions.collect::<Vec<_>>(), "tables": self.tables,
            "sets": self.sets, "globals": self.globals, "metas": self.metas,
            "types": self.types, "aliases": self.aliases,
            "classes": classes.collect::<Vec<_>>(),
        })
    }
}

pub fn extract(path: &str, source: &str, language: &str) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file = json!({
        "id": format!("file:{path}"), "kind": "file",
        "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
        "qualifiedName": path, "filePath": path, "language": language, "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let (tokens, comments, clean) = lex::lex(source);
    let breaks = source.bytes().enumerate().filter(|(_, b)| *b == b'\n');
    let mut reader = Reader {
        path,
        language,
        source,
        lines: [0]
            .into_iter()
            .chain(breaks.map(|(at, _)| at + 1))
            .collect(),
        now,
        tokens,
        comments,
        comment: 0,
        at: 0,
        clean,
        depth: 0,
        nodes: vec![file],
        edges: Vec::new(),
        ids: FastSet::default(),
        rows: vec![Row::Unknown],
        known: FastMap::from_iter([(Row::Unknown, 0)]),
        visible: Vec::new(),
        locals: Vec::new(),
        functions: vec![Function::default()],
        tables: Vec::new(),
        sets: Vec::new(),
        globals: Vec::new(),
        metas: Vec::new(),
        types: vec![json!([])],
        aliases: Vec::new(),
        classes: Vec::new(),
        generics: Vec::new(),
        sites: Vec::new(),
        owner: 0,
        function: 0,
        docs: Docs::default(),
        naming: None,
        expected: None,
        pending: Value::Null,
        prefix: String::new(),
    };
    reader.block();
    reader.annotations();
    if codegraph_kernel::rejects_source(!reader.clean) {
        return Err(format!("defer: malformed {language} source"));
    }
    let uses = reader.uses();
    let mut result = json!({"unresolvedReferences": [], "errors": [], "durationMs": 0});
    if !uses.is_empty() {
        result["uses"] = uses.into();
    }
    result["nodes"] = std::mem::take(&mut reader.nodes).into();
    result["edges"] = std::mem::take(&mut reader.edges).into();
    result["lua"] = reader.facts();
    Ok(result)
}
