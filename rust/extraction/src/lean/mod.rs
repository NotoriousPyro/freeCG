// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Declarations of Lean 4 and the names that they use.
//!
//! Lean has no fixed grammar: a file can declare notation and use it in the next line. This
//! reads the commands of a file by the words that start them. What is unknown inside of one
//! command never reaches the next, so a file has no syntax errors.
//!
//! `file["lean"]` keeps what the resolver needs: imports, and the namespace and `open`
//! commands around each use, as numbered contexts.

pub mod compiled;
mod lexer;
mod terms;

use crate::files::FastMap;
use crate::resolve::lean::translate::translated;
use crate::resolve::Uses;
use crate::value::{json, Value};
use lexer::{Kind, Token};
use sha2::{Digest, Sha256};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};
use terms::{arrow, atomic, keyword, root, Contexts, How, Locals, Of, Use, Walker, Written};

/// Longest signature, in characters.
const SIGNATURE_LIMIT: usize = 400;

fn modifier(word: &str) -> bool {
    matches!(
        word,
        "private"
            | "protected"
            | "public"
            | "meta"
            | "noncomputable"
            | "partial"
            | "unsafe"
            | "nonrec"
            | "scoped"
            | "local"
    )
}

/// Commands that declare something with a name and maybe a value.
fn declares(word: &str) -> Option<&'static str> {
    Some(match word {
        "theorem"
        | "lemma"
        | "def"
        | "abbrev"
        | "opaque"
        | "axiom"
        | "instance"
        | "irreducible_def"
        | "alias"
        | "initialize"
        | "builtin_initialize"
        | "register_option"
        | "register_builtin_option"
        | "example"
        | "proof_wanted"
        | "theorem_wanted"
        | "def_wanted"
        | "simproc"
        | "simproc_decl"
        | "dsimproc"
        | "dsimproc_decl"
        | "builtin_simproc"
        | "builtin_dsimproc"
        | "builtin_simproc_decl"
        | "builtin_dsimproc_decl" => "function",
        "structure" => "struct",
        "class" => "trait",
        "inductive" | "coinductive" => "enum",
        _ => return None,
    })
}

/// Commands that also start one when they are not in the first column.
fn command(word: &str) -> bool {
    declares(word).is_some_and(|_| word != "alias" && word != "initialize")
        || matches!(
            word,
            "namespace" | "section" | "end" | "mutual" | "variable" | "universe"
        )
}

/// Words in the first column that go on with the command before.
fn continues(word: &str) -> bool {
    matches!(
        word,
        "where"
            | "by"
            | "termination_by"
            | "decreasing_by"
            | "with"
            | "else"
            | "then"
            | "do"
            | "from"
            | "fun"
            | "let"
            | "have"
            | "show"
            | "exact"
            | "simp"
            | "rw"
            | "intro"
            | "calc"
            | "if"
            | "match"
            | "at"
            | "in"
            | "using"
            | "extends"
            | "return"
            | "for"
            | "obtain"
            | "refine"
            | "apply"
    )
}

/// A name without the quotes of its parts.
fn plain(name: &str) -> String {
    if name.is_ascii() {
        return name.to_owned();
    }
    name.replace(['«', '»'], "")
}

fn join(space: &str, name: &str) -> String {
    match space {
        "" => name.to_owned(),
        _ => format!("{space}.{name}"),
    }
}

/// What `open`, `namespace` and `section` have added up to a place.
#[derive(Default)]
struct Scopes<'a> {
    space: String,
    /// Clauses of `open`, with the namespace that they are in.
    opens: Vec<Value>,
    /// Numbered pairs of a namespace and its clauses.
    contexts: Vec<Value>,
    known: FastMap<String, usize>,
    /// Numbers of namespaces with the clauses of now.
    here: FastMap<String, usize>,
    frames: Vec<Frame<'a>>,
}

struct Frame<'a> {
    name: &'a str,
    row: usize,
    space: usize,
    opens: usize,
    locals: usize,
    variables: usize,
    /// The node of a namespace.
    node: Option<usize>,
}

impl Scopes<'_> {
    fn open(&mut self, clauses: Vec<Value>) {
        self.opens.extend(clauses);
        self.here.clear();
    }

    fn close(&mut self, opens: usize) {
        if self.opens.len() > opens {
            self.opens.truncate(opens);
            self.here.clear();
        }
    }

    /// The number of a namespace with the clauses of now.
    fn inside(&mut self, space: &str) -> usize {
        if let Some(number) = self.here.get(space) {
            return *number;
        }
        let opens = std::mem::take(&mut self.opens);
        let number = self.number(space, &opens);
        self.opens = opens;
        self.here.insert(space.to_owned(), number);
        number
    }

    fn number(&mut self, space: &str, opens: &[Value]) -> usize {
        let context = json!([space, opens]);
        let next = self.contexts.len();
        let number = *self.known.entry(context.to_string()).or_insert(next);
        if number == next {
            self.contexts.push(context);
        }
        number
    }
}

/// Clauses of `open A B`, `open A (x y)`, `open A hiding x` and `open A renaming x → y`.
fn clauses(space: &str, tokens: &[Token]) -> Vec<Value> {
    let names = |from: usize| -> Vec<String> {
        let names = tokens[from..].iter().filter(|t| t.kind == Kind::Name);
        names.map(|t| plain(t.text)).collect()
    };
    if let Some(at) = tokens
        .iter()
        .position(|t| matches!(t.text, "(" | "hiding" | "renaming"))
    {
        let Some(name) = tokens.first().filter(|t| t.kind == Kind::Name && at == 1) else {
            return Vec::new();
        };
        return vec![json!([
            space,
            plain(name.text),
            tokens[at].text,
            names(at + 1)
        ])];
    }
    // `open scoped A` adds notation, but no names.
    let scoped = tokens.first().is_some_and(|t| t.text == "scoped");
    let names = names(usize::from(scoped)).into_iter();
    names
        .map(|name| {
            if scoped {
                json!([space, name, "scoped"])
            } else {
                json!([space, name])
            }
        })
        .collect()
}

impl<'a> Contexts<'a> for Scopes<'_> {
    fn open(&mut self, context: usize, clause: &[Token<'a>]) -> usize {
        let space = self.contexts[context][0]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut opens = self.contexts[context][1]
            .as_array()
            .map(<[Value]>::to_vec)
            .unwrap_or_default();
        opens.extend(clauses(&space, clause));
        self.number(&space, &opens)
    }
}

struct Reader<'t, 'a> {
    path: &'a str,
    source: &'a str,
    tokens: &'t [Token<'a>],
    pairs: &'t [usize],
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
    scopes: Scopes<'a>,
    locals: Locals<'a>,
    uses: Vec<Use<'a>>,
    /// Full names of functions after `where` and `let rec`.
    helpers: Vec<String>,
    /// The declaration whose type is read, or that says `nonrec`.
    own: Option<usize>,
    owner: Option<usize>,
    /// First and last line of `mutual` blocks.
    mutual: Vec<(usize, usize)>,
    constructors: FastMap<&'a str, ()>,
    /// `export A (x)`: namespace, `A` and `x`.
    exports: Vec<Value>,
    /// Other names of nodes, such as the constructor of a structure.
    others: Vec<Value>,
    /// Node, explicit arguments, those that `variable` may add, the type behind them, the
    /// context, and the value of `abbrev T := A x` or `alias a := b`.
    types: Vec<Value>,
    /// Text, kind, strength, the name that it stands for, whether that is all, where it
    /// holds and the context.
    notations: Vec<Value>,
    /// Attributes that make a declaration with another name: attribute, given name, whether
    /// it exists already, and node.
    made: Vec<Value>,
    /// Declarations, or names of them, with attributes that make others with a longer name.
    longer: Vec<Value>,
    /// Words that `to_dual_name_hint` and `to_additive_name_hint` add for this file.
    hints: Vec<Value>,
    /// Explicit names from `variable`.
    variables: Vec<&'a str>,
}

/// A command from its modifiers to its last token.
#[derive(Clone, Copy, Default)]
struct Head<'a> {
    /// First token that is not the comment.
    start: usize,
    doc: Option<&'a str>,
    visibility: Option<&'static str>,
    attributes: (usize, usize),
    /// The namespace in `scoped[A]`.
    place: Option<usize>,
    /// The word of the command.
    word: usize,
}

#[derive(Default)]
struct Declared<'a> {
    kind: &'static str,
    name: String,
    /// Without the namespace that is open.
    full: String,
    start: usize,
    end: usize,
    signature: String,
    head: Head<'a>,
}

impl<'t, 'a> Reader<'t, 'a> {
    fn text(&self, at: usize) -> &'a str {
        self.tokens.get(at).map_or("", |t| t.text)
    }

    fn walker(&mut self, context: usize, how: How) -> Walker<'_, 'a> {
        Walker {
            source: self.source,
            expected: None,
            again: false,
            tokens: self.tokens,
            pairs: self.pairs,
            locals: &mut self.locals,
            uses: &mut self.uses,
            constructors: &self.constructors,
            contexts: &mut self.scopes,
            context,
            how,
            own: self.own,
            owner: self.owner,
            steps: false,
            cases: Vec::new(),
        }
    }

    fn context(&mut self) -> usize {
        let space = std::mem::take(&mut self.scopes.space);
        let number = self.scopes.inside(&space);
        self.scopes.space = space;
        number
    }

    /// Context inside of a declaration named `full`: `theorem A.b` is in namespace `A`.
    fn inside(&mut self, full: &str) -> usize {
        let space = full.rsplit_once('.').map_or("", |(space, _)| space);
        self.scopes.inside(space)
    }

    /// Parent of a new node.
    fn parent(&self) -> String {
        let node = self.scopes.frames.iter().rev().find_map(|f| f.node);
        self.nodes[node.unwrap_or(0)]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn declare(&mut self, parent: &str, new: Declared) -> usize {
        let (first, last) = (&self.tokens[new.start], &self.tokens[new.end - 1]);
        let line = first.row + 1;
        let (kind, name) = (new.kind, &new.name);
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{line}", self.path));
        let digit = |b: u8| char::from(b"0123456789abcdef"[usize::from(b)]);
        let hex = digest[..16]
            .iter()
            .flat_map(|b| [digit(b >> 4), digit(b & 15)]);
        let id = format!("{kind}:") + &hex.collect::<String>();
        self.edges
            .push(json!({"source": parent, "target": id, "kind": "contains"}));
        let tail = last.text.rsplit('\n').next().unwrap_or_default();
        let width = tail.encode_utf16().count();
        let lines = last.text.matches('\n').count();
        let mut node = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": new.full.replace('.', "::"),
            "filePath": self.path, "language": "lean", "updatedAt": self.now,
            "startLine": line, "endLine": last.row + 1 + lines,
            "startColumn": first.column,
            "endColumn": if lines > 0 { width } else { last.column + width },
        });
        if !new.signature.is_empty() {
            node["signature"] = new.signature.into();
        }
        if let Some(doc) = new.head.doc {
            let doc = doc.trim_start_matches("/--").trim_end_matches("-/").trim();
            node["docstring"] = doc.into();
        }
        if let Some(visibility) = new.head.visibility {
            node["visibility"] = visibility.into();
        }
        node["isExported"] = (new.head.visibility != Some("private")).into();
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    /// Source text on one line, without comments.
    fn signature(&self, from: usize, to: usize) -> String {
        let mut out = String::new();
        let mut last = None;
        for token in self.tokens[from..to].iter().filter(|t| t.kind != Kind::Doc) {
            if last.is_some_and(|end| end < token.start) {
                out.push(' ');
            }
            last = Some(token.end);
            out.push_str(token.text);
            if out.len() > SIGNATURE_LIMIT * 4 {
                break;
            }
        }
        if out.chars().count() > SIGNATURE_LIMIT {
            out = out.chars().take(SIGNATURE_LIMIT - 1).chain(['…']).collect();
        }
        out
    }

    /// Doc comment, attributes and modifiers in front of a command.
    fn head(&self, from: usize, to: usize) -> Head<'a> {
        let mut head = Head {
            start: from,
            word: from,
            ..Head::default()
        };
        let mut at = from;
        while at < to {
            let token = &self.tokens[at];
            if token.kind == Kind::Doc {
                head.doc = Some(token.text);
                if at == head.start {
                    head.start = at + 1;
                }
                at += 1;
            } else if token.text == "@[" {
                head.attributes = (at + 1, self.pairs[at]);
                at = self.pairs[at].max(at) + 1;
            } else if token.text == "scoped"
                && self.text(at + 1) == "["
                && self.pairs[at + 1] == at + 3
            {
                // `scoped[A] notation` of Mathlib
                head.place = Some(at + 2);
                at += 4;
            } else if modifier(token.text) {
                match token.text {
                    "private" => head.visibility = Some("private"),
                    "protected" => head.visibility = Some("protected"),
                    _ => {}
                }
                at += 1;
            } else {
                break;
            }
        }
        head.word = at.min(to);
        head.start = head.start.min(head.word);
        head
    }

    /// Whether a command starts at a token that is the first of its line.
    fn starts(&self, at: usize) -> bool {
        let head = self.head(at, self.tokens.len());
        let word = self.text(head.word);
        if self.tokens[at].column > 0 {
            return command(word) && (word != "end" || head.word == at);
        }
        if self.tokens[at].kind == Kind::Doc || matches!(self.text(at), "@[" | "#") {
            return true;
        }
        if self.tokens[at].kind != Kind::Name
            || self.tokens[at].text.contains('.') && !self.text(at).starts_with('#')
        {
            return false;
        }
        if self.text(at) == "deriving" {
            return self.text(at + 1) == "instance";
        }
        if matches!(self.text(at), "open" | "set_option") || command(word) || head.word > at {
            return true;
        }
        let last = at.checked_sub(1).map(|p| &self.tokens[p]);
        !continues(word)
            && last.is_none_or(|l| {
                l.kind != Kind::Symbol || matches!(l.text, ")" | "]" | "}" | "⟩" | "_")
            })
    }

    /// Attributes that name another declaration.
    fn attributes(&mut self, head: Head<'a>, context: usize) {
        let (from, to) = head.attributes;
        let mut at = from;
        while at < to {
            let mut end = at;
            while end < to && self.text(end) != "," {
                end = self.pairs[end].max(end) + 1;
            }
            while modifier(self.text(at)) || matches!(self.text(at), "←" | "-") {
                at += 1;
            }
            if matches!(
                self.text(at),
                "deprecated" | "implemented_by" | "inherit_doc" | "csimp" | "wf_preprocess"
            ) {
                self.walker(context, How::Value)
                    .range((at + 1).min(end), end);
            }
            at = end + 1;
        }
    }

    /// Ends of the names of what attributes make: `@[reassoc] f` makes `f_assoc`.
    fn longer(&self, from: usize, to: usize) -> Vec<&'static str> {
        let ends = (from..to).filter_map(|at| match self.text(at) {
            // The end is the name of a field.
            "simps" | "simps!" | "simps?" => Some(""),
            "reassoc" => Some("assoc"),
            "elementwise" => Some("apply"),
            "ext" => Some("iff"),
            _ => None,
        });
        ends.collect()
    }

    /// `@[to_additive name]` and `@[to_dual]` of Mathlib make another declaration.
    fn makes(&mut self, head: Head<'a>, node: usize) {
        let (from, to) = head.attributes;
        let ends = self.longer(from, to);
        if !ends.is_empty() {
            self.longer.push(json!([ends, node]));
        }
        for at in from..to {
            let kind = self.text(at);
            let starts = at == from || matches!(self.text(at - 1), "," | ":=" | "←");
            if !starts || !matches!(kind, "to_additive" | "to_dual") {
                continue;
            }
            let mut next = at + 1;
            let mut exists = false;
            loop {
                match self.text(next) {
                    "(" => next = self.pairs[next].max(next),
                    "existing" => exists = true,
                    "?" => {}
                    _ => break,
                }
                next += 1;
            }
            let name = self
                .tokens
                .get(next)
                .filter(|t| next < to && t.kind == Kind::Name);
            let name = name.map_or(String::new(), |t| plain(t.text));
            if matches!(name.as_str(), "self" | "none") {
                continue;
            }
            self.made.push(json!([kind, name, exists, node]));
        }
    }

    /// Write the names that attributes make into the comment of the declaration, so that
    /// a search for `sum_x` finds the `prod_x` that makes it. No file has them.
    fn tell_made(&mut self) {
        for made in &self.made {
            let (Some(kind), Some(node)) = (made[0].as_str(), made[3].as_u64()) else {
                continue;
            };
            let node = &mut self.nodes[node as usize];
            let own = node["name"].as_str().unwrap_or_default();
            let new = match made[1].as_str().unwrap_or_default() {
                "" => {
                    let dual = kind == "to_dual";
                    let hints = self.hints.iter().filter(|h| h[0] == dual);
                    let hints = hints.filter_map(|h| Some((h[1].as_str()?, h[2].as_str()?)));
                    let hints: Vec<_> = hints
                        .flat_map(|(a, b)| [Some((a, b)), dual.then_some((b, a))])
                        .flatten()
                        .collect();
                    translated(own, dual, &hints)
                }
                name => name.rsplit('.').next().unwrap_or(name).to_owned(),
            };
            if made[2] == true || new == own {
                continue;
            }
            let doc = node["docstring"].as_str().unwrap_or_default();
            let doc = format!("{doc}\n\nAlso makes `{new}` (`@[{kind}]`).");
            node["docstring"] = doc.trim_start().into();
        }
    }

    fn commands(&mut self) {
        let count = self.tokens.len();
        let mut at = 0;
        while at < count {
            let mut end = at + 1;
            // Attributes and comments may stand on lines of their own.
            let word = self.head(at, count).word;
            while end < count {
                // `open A in` belongs to the next line.
                let joins = self.text(end - 1) == "in";
                if end > word && self.tokens[end].first && !joins && self.starts(end) {
                    break;
                }
                end += 1;
            }
            self.command(at, end);
            at = end;
        }
        while let Some(frame) = self.scopes.frames.pop() {
            self.close(&frame, count.saturating_sub(1));
        }
    }

    /// Give a namespace its last line.
    fn close(&mut self, frame: &Frame<'a>, at: usize) {
        if let (Some(node), Some(token)) = (frame.node, self.tokens.get(at)) {
            let lines = token.text.matches('\n').count();
            self.nodes[node]["endLine"] = (token.row + 1 + lines).into();
            let tail = token.text.rsplit('\n').next().unwrap_or_default();
            let column = if lines > 0 { 0 } else { token.column };
            self.nodes[node]["endColumn"] = (column + tail.encode_utf16().count()).into();
        }
    }

    /// Where `in` ends the first of two commands, `open X in theorem y`.
    fn joined(&self, from: usize, to: usize) -> Option<usize> {
        let mut at = from;
        while at < to {
            if self.text(at) == "in" && self.tokens[at].kind == Kind::Name {
                return Some(at);
            }
            at = self.pairs[at].max(at) + 1;
        }
        None
    }

    fn command(&mut self, from: usize, to: usize) {
        let head = self.head(from, to);
        let word = head.word;
        if word >= to {
            return;
        }
        let text = self.text(word);
        if matches!(
            text,
            "open"
                | "set_option"
                | "variable"
                | "omit"
                | "include"
                | "attribute"
                | "universe"
                | "unseal"
                | "seal"
                | "local"
                | "scoped"
        ) {
            if let Some(end) = self.joined(word + 1, to) {
                let (opens, locals) = (self.scopes.opens.len(), self.locals.len());
                self.simple(word, end);
                self.command(end + 1, to);
                self.scopes.close(opens);
                self.locals.truncate(locals);
                return;
            }
        }
        if let Some(kind) = declares(text) {
            return self.declaration(kind, head, to);
        }
        match text {
            "namespace" | "section" | "mutual" | "end" => self.scope(head, to),
            _ if head.place.is_some() => {
                // It holds where the namespace is open.
                let name = plain(head.place.map_or("", |p| self.text(p)));
                let space = std::mem::replace(&mut self.scopes.space, name);
                self.simple(word, to);
                self.scopes.space = space;
            }
            _ => self.simple(word, to),
        }
    }

    fn scope(&mut self, head: Head<'a>, to: usize) {
        let word = head.word;
        let name = self
            .tokens
            .get(word + 1)
            .filter(|t| word + 1 < to && t.kind == Kind::Name);
        let name = name.map_or("", |t| t.text);
        if self.text(word) == "end" {
            let count = if name.is_empty() {
                1
            } else {
                plain(name).split('.').count()
            };
            for _ in 0..count {
                if let Some(frame) = self.scopes.frames.pop() {
                    if frame.name == "mutual" {
                        self.mutual.push((frame.row, self.tokens[word].row));
                    }
                    self.scopes.space.truncate(frame.space);
                    self.scopes.close(frame.opens);
                    self.locals.truncate(frame.locals);
                    self.variables.truncate(frame.variables);
                    self.close(&frame, if name.is_empty() { word } else { word + 1 });
                }
            }
            return;
        }
        let space = self.text(word) == "namespace";
        if space && name.is_empty() {
            return;
        }
        let mut rest = name;
        loop {
            let part = root(rest);
            let mutual = self.text(word) == "mutual";
            let mut frame = Frame {
                name: if mutual { "mutual" } else { part },
                row: self.tokens[word].row,
                space: self.scopes.space.len(),
                opens: self.scopes.opens.len(),
                locals: self.locals.len(),
                variables: self.variables.len(),
                node: None,
            };
            if space {
                let part = plain(frame.name);
                let next = match part.as_str() {
                    "_root_" => String::new(),
                    _ => join(&self.scopes.space, &part),
                };
                self.scopes.space = next;
            }
            rest = rest.get(part.len() + 1..).unwrap_or_default();
            if rest.is_empty() && space {
                let new = Declared {
                    kind: "namespace",
                    name: plain(name),
                    full: self.scopes.space.clone(),
                    start: word,
                    end: word + 2,
                    ..Declared::default()
                };
                let parent = self.parent();
                frame.node = Some(self.declare(&parent, new));
            }
            self.scopes.frames.push(frame);
            if rest.is_empty() {
                return;
            }
        }
    }

    /// A command that declares nothing.
    fn simple(&mut self, word: usize, to: usize) {
        let from = word + 1;
        match self.text(word) {
            "open" => {
                let clause = &self.tokens[from..to];
                let new = clauses(&self.scopes.space, clause);
                // `open A (x)` uses `A.x`.
                let context = self.context();
                if let Some(open) = clause
                    .iter()
                    .position(|t| matches!(t.text, "(" | "hiding" | "renaming"))
                {
                    self.members(clause[0], &clause[open + 1..], context);
                }
                self.scopes.open(new);
            }
            "export" => {
                let clause = &self.tokens[from..to];
                if clause.len() > 2 && clause[1].text == "(" {
                    let context = self.context();
                    self.members(clause[0], &clause[2..], context);
                    let space = self.scopes.space.clone();
                    for name in clause[2..].iter().filter(|t| t.kind == Kind::Name) {
                        self.exports.push(json!([
                            space,
                            plain(clause[0].text),
                            plain(name.text),
                            context
                        ]));
                    }
                }
            }
            "variable" => {
                let context = self.context();
                let mut walker = self.walker(context, How::Type);
                walker.again = true;
                walker.parameters(from, to);
                let mut at = from;
                while at < to {
                    if self.text(at) == "(" {
                        let names = self.tokens[at + 1..self.pairs[at].max(at + 1)].iter();
                        let names = names.take_while(|t| atomic(t)).map(|t| t.text);
                        self.variables.extend(names);
                    }
                    at = self.pairs[at].max(at) + 1;
                }
            }
            "universe" | "universes" => {
                for at in from..to {
                    self.locals.bind(self.text(at), None);
                }
            }
            "set_option" | "module" | "import" | "prelude" | "omit" | "include"
            | "library_note" | "declare_syntax_cat" | "syntax" | "register_simp_attr"
            | "deprecated_module" | "assert_not_exists" => {}
            "attribute" => {
                let context = self.context();
                let names = if self.text(from) == "[" {
                    self.pairs[from].max(from) + 1
                } else {
                    from
                };
                if self.text(from) == "[" {
                    let ends = self.longer(from + 1, self.pairs[from]);
                    for at in names..to {
                        if !ends.is_empty() && self.tokens[at].kind == Kind::Name {
                            let name = plain(self.text(at));
                            self.longer.push(json!([ends, name, self.scopes.space]));
                        }
                    }
                    let attributes = (from + 1, self.pairs[from]);
                    self.attributes(
                        Head {
                            attributes,
                            ..Head::default()
                        },
                        context,
                    );
                }
                self.walker(context, How::Type).range(names.min(to), to);
            }
            "initialize_simps_projections" => {
                let context = self.context();
                let end = (from..to).find(|i| self.text(*i) == "(").unwrap_or(to);
                self.walker(context, How::Type).range(from, end);
            }
            "to_dual_name_hint" | "to_additive_name_hint" => {
                let dual = self.text(word).contains("dual");
                let names: Vec<_> = (from..to)
                    .filter(|i| self.tokens[*i].kind == Kind::Name)
                    .collect();
                for pair in names.as_chunks::<2>().0 {
                    self.hints
                        .push(json!([dual, self.text(pair[0]), self.text(pair[1])]));
                }
            }
            "insert_to_additive_translation" | "insert_to_dual_translation" => {
                let kind = if self.text(word).contains("dual") {
                    "to_dual"
                } else {
                    "to_additive"
                };
                self.made.push(json!([
                    kind,
                    plain(self.text(from + 1)),
                    true,
                    plain(self.text(from))
                ]));
            }
            "macro_rules" | "macro" | "elab" | "elab_rules" | "notation" | "notation3"
            | "infix" | "infixl" | "infixr" | "prefix" | "postfix" | "binder_predicate" => {
                let context = self.context();
                let locals = self.locals.len();
                let mut start = from;
                self.notation(word, to, context);
                if let Some(end) = self
                    .walker(context, How::Type)
                    .find(from, to, |t| arrow(t.text))
                {
                    for at in from..end {
                        if atomic(&self.tokens[at]) {
                            self.locals.bind(self.text(at), None);
                        }
                    }
                    start = if self.text(from) == "|" {
                        from
                    } else {
                        end + 1
                    };
                }
                self.walker(context, How::Value).range(start, to);
                self.locals.truncate(locals);
            }
            _ => {
                let context = self.context();
                let locals = self.locals.len();
                let from = if self.text(word) == "#" {
                    word + 2
                } else {
                    from
                };
                self.walker(context, How::Value).range(from.min(to), to);
                self.locals.truncate(locals);
            }
        }
    }

    /// `infixr:25 " →ₙ* " => MulHom` and `notation:25 A " →ₗ[" R "] " B => LinearMap R A B`
    fn notation(&mut self, word: usize, to: usize, context: usize) {
        let place = match self.text(word.wrapping_sub(1)) {
            place @ ("scoped" | "local") => place,
            "]" if word > 3 && self.text(word - 4) == "scoped" => "scoped",
            _ => "",
        };
        if self.text(word) == "macro_rules" {
            // `| `($R[X]) => `(Polynomial $R)`
            let Some(rule) = (word + 1..to).find(|i| self.text(*i) == "|") else {
                return;
            };
            let words: Vec<_> = (rule + 1..to.min(rule + 13))
                .map(|i| self.text(i))
                .collect();
            let ["`", "(", "$", _, "[", inner, "]", ")", "=>", "`", "(", name] = words[..] else {
                return;
            };
            if [rule + 6, rule + 12]
                .iter()
                .all(|i| self.tokens[*i].kind == Kind::Name)
            {
                self.notations.push(json!([
                    format!("[{inner}]"),
                    "postfix",
                    1024,
                    plain(name),
                    false,
                    place,
                    context
                ]));
            }
            return;
        }
        let kind = self.text(word).trim_end_matches('3');
        if !matches!(
            kind,
            "notation" | "infix" | "infixl" | "infixr" | "prefix" | "postfix"
        ) {
            return;
        }
        let Some(arrow) = (word + 1..to).find(|i| arrow(self.text(*i))) else {
            return;
        };
        let mut at = word + 1;
        let mut strength = 1024;
        if self.text(at) == ":" {
            strength = self.text(at + 1).parse().unwrap_or(1024);
            at += 2;
        }
        while self.text(at) == "(" && at < arrow {
            at = self.pairs[at].max(at) + 1;
        }
        let Some(token) = (at..arrow)
            .find(|i| self.tokens[*i].kind == Kind::Literal && self.text(*i).starts_with('"'))
        else {
            return;
        };
        let text = self.text(token).trim_matches('"').trim();
        let kind = match kind {
            "notation" if token == at && at + 1 == arrow => "whole",
            // `A " →ₗ[" R "] " B`
            "notation" if token > at => "infixr",
            "notation" => "prefix",
            kind => kind,
        };
        let mut value = arrow + 1;
        while matches!(self.text(value), "(" | "@") && value + 1 < to {
            value += 1;
        }
        let known = self
            .tokens
            .get(value)
            .filter(|t| value < to && t.kind == Kind::Name && !keyword(t.text));
        let name = known.map_or(String::new(), |t| plain(t.text));
        // The value is read outside of the namespace.
        self.notations.push(json!([
            text,
            kind,
            strength,
            name,
            value + 1 == to,
            place,
            context
        ]));
    }

    /// Remember the type of a node for `x.member`.
    fn typed(
        &mut self,
        node: usize,
        tokens: (usize, usize),
        of: Written,
        value: Value,
        context: usize,
    ) {
        if of.head.is_empty() && value.is_null() {
            return;
        }
        let mut variables = self.variables.clone();
        variables.sort_unstable();
        variables.dedup();
        if !variables.is_empty() {
            let used = |name: &&str| {
                self.tokens[tokens.0..tokens.1]
                    .iter()
                    .any(|t| t.kind == Kind::Name && root(t.text) == *name)
            };
            variables.retain(used);
        }
        self.types.push(json!([
            node,
            of.explicit,
            variables.len(),
            of.value(),
            context,
            value
        ]));
    }

    /// The names in `open A (x y)` and `export A (x y)`.
    fn members(&mut self, of: Token<'a>, names: &[Token<'a>], context: usize) {
        for name in names.iter().filter(|t| t.kind == Kind::Name) {
            self.uses.push(Use {
                name: name.text,
                of: Some(Rc::new(Of::Space(of.text))),
                how: How::Type,
                context,
                helper: None,
                own: None,
                row: name.row,
                column: name.column,
            });
        }
    }

    fn declaration(&mut self, kind: &'static str, head: Head<'a>, to: usize) {
        let word = head.word;
        let mut kind = kind;
        let mut at = word + 1;
        if self.text(word) == "class" {
            match self.text(at) {
                "abbrev" => at += 1,
                "inductive" => {
                    kind = "enum";
                    at += 1;
                }
                _ => {}
            }
        }
        // `instance (priority := low) name`
        while self.text(at) == "(" && self.text(at + 2) == ":=" && at < to {
            at = self.pairs[at].max(at) + 1;
        }
        let context = self.context();
        if self.text(word) == "alias" {
            return self.alias(head, at, to, context);
        }
        let name = self.tokens.get(at).filter(|t| {
            at < to
                && t.kind == Kind::Name
                && !matches!(t.text, "where" | "extends" | "deriving" | "with" | "by")
        });
        let named = name.is_some() && self.text(word) != "example";
        let mut full = String::new();
        // `def A.f` opens `A` for itself, `def _root_.A.f` does not.
        let absolute = named && name.is_some_and(|n| n.text.starts_with("_root_."));
        if let Some(name) = name.filter(|_| named) {
            let name = plain(name.text);
            full = match name.strip_prefix("_root_.") {
                Some(name) => name.to_owned(),
                None => join(&self.scopes.space, &name),
            };
            at += 1;
        }
        let locals = self.locals.len();
        // `name.{u v}`
        if self.text(at) == "." && self.text(at + 1) == "{" && at + 1 < to {
            let close = self.pairs[at + 1];
            for level in at + 2..close {
                self.locals.bind(self.text(level), None);
            }
            at = close.max(at + 1) + 1;
        }
        let body = self.body(at, to, kind);
        let extends = (kind == "struct" || kind == "trait")
            .then(|| {
                self.walker(context, How::Type)
                    .find(at, body, |t| t.text == "extends")
            })
            .flatten();
        let colon = self
            .walker(context, How::Type)
            .find(at, extends.unwrap_or(body), |t| t.text == ":");
        let end = to;
        let owner = if matches!(
            self.text(word),
            "example" | "proof_wanted" | "theorem_wanted" | "def_wanted"
        ) || !named && self.text(word) != "instance"
        {
            None
        } else {
            let signature = self.signature(word, body);
            let (name, qualified) = if named {
                (
                    full.rsplit('.').next().unwrap_or(&full).to_owned(),
                    full.clone(),
                )
            } else {
                // The compiler makes up a name. Show the class and its arguments.
                let start = colon.map_or(at, |c| c + 1);
                let mut name = self.signature(start, body);
                if name.chars().count() > 80 {
                    name = name.chars().take(79).chain(['…']).collect();
                }
                let name = format!("instance {name}");
                (name.clone(), join(&self.scopes.space, &name))
            };
            let parent = self.parent();
            let new = Declared {
                kind,
                name,
                full: qualified,
                start: head.start,
                end,
                signature,
                head,
            };
            let node = self.declare(&parent, new);
            // What a theorem states is in its signature.
            if let Some(colon) = colon.filter(|_| {
                let word = self.text(word);
                kind == "function"
                    && matches!(word, "def" | "abbrev" | "opaque" | "irreducible_def")
            }) {
                self.nodes[node]["returnType"] = self.signature(colon + 1, body).into();
            }
            Some(node)
        };
        let inner = if named && !absolute {
            self.inside(&full)
        } else {
            context
        };
        self.own = owner.filter(|_| !matches!(kind, "struct" | "trait" | "enum"));
        // `x.f` in the proof of `T.f` is another `f`, but a function can call itself.
        self.owner = self
            .own
            .filter(|_| matches!(self.text(word), "theorem" | "lemma"));
        self.attributes(head, inner);
        if let Some(owner) = owner {
            self.makes(head, owner);
        }
        let parameters = [colon, extends].into_iter().flatten().min().unwrap_or(body);
        self.walker(inner, How::Type).parameters(at, parameters);
        let mut of = None;
        if kind == "function" {
            let walker = self.walker(inner, How::Type);
            let mut written = colon.map_or(Written::default(), |c| walker.written(c + 1, body));
            written.explicit += walker.explicit(at, parameters);
            // `def T (x : A) : Type := U x` has the members of `U`.
            let sort = colon.is_none_or(|c| matches!(self.text(c + 1), "Type" | "Prop" | "Sort"));
            let mut value = Value::Null;
            if sort && matches!(self.text(word), "def" | "abbrev") && self.text(body) == ":=" {
                let found = self.walker(inner, How::Type).written(body + 1, to);
                if found.explicit == 0 && !found.head.is_empty() {
                    value = plain(&found.head).into();
                }
                // Without a type, it is that of the value.
                if colon.is_none() {
                    let found = self.walker(inner, How::Type).expression(body + 1, to);
                    if let Some(found) = found {
                        value = json!([value, found.value()]);
                    }
                }
            }
            if let Some(owner) = owner {
                self.typed(owner, (at, body), written.clone(), value, inner);
            }
            if colon.is_some() && !written.head.is_empty() {
                let explicit = written.explicit;
                of = Some(Rc::new(Of::Type(written, explicit)));
            }
        }
        if let Some(extends) = extends {
            self.extends(owner, extends, body, inner);
        }
        if let Some(colon) = colon {
            let end = extends.filter(|e| *e > colon).unwrap_or(body);
            self.walker(inner, How::Type).range(colon + 1, end);
        }
        match (kind, owner) {
            ("enum", Some(owner)) => self.constructors(owner, &full, body, to, inner),
            ("struct" | "trait", Some(owner)) => self.structure(owner, &full, body, to, inner),
            _ => {
                if (head.start..word).all(|i| self.text(i) != "nonrec") {
                    self.own = None;
                }
                let whole = owner.and_then(|o| self.nodes[o]["qualifiedName"].as_str());
                let whole = whole.map(|w| w.replace("::", "."));
                self.value(word, body, to, inner, owner.zip(whole), of);
            }
        }
        (self.own, self.owner) = (None, None);
        self.locals.truncate(locals);
    }

    /// Where the signature of a declaration ends.
    fn body(&mut self, from: usize, to: usize, kind: &str) -> usize {
        let pairs = self.pairs;
        let mut at = from;
        while at < to {
            let token = &self.tokens[at];
            let ends = match token.text {
                ":=" | "where" | "deriving" => true,
                "|" => token.first || kind == "enum",
                "extends" => false,
                _ => false,
            };
            if ends && token.kind != Kind::Literal {
                return at;
            }
            at = pairs[at].max(at) + 1;
        }
        to
    }

    /// Declare a function after `where` or `let rec`.
    fn helper(&mut self, owner: Option<&(usize, String)>, from: usize, name: usize, to: usize) {
        let own = self.text(name);
        let Some((owner, whole)) = owner else {
            return self.locals.bind(own, None);
        };
        let id = self.nodes[*owner]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let full = join(whole, &plain(own));
        let body = self.body(name + 1, to, "function");
        let mut head = self.head(from, name + 1);
        head.visibility = None;
        let new = Declared {
            kind: "function",
            name: plain(own),
            full: full.clone(),
            start: name,
            end: to,
            signature: self.signature(name, body),
            head,
        };
        self.declare(&id, new);
        self.locals.helper(own, self.helpers.len());
        self.helpers.push(full);
    }

    fn value(
        &mut self,
        word: usize,
        body: usize,
        to: usize,
        context: usize,
        owner: Option<(usize, String)>,
        of: Option<Rc<Of<'a>>>,
    ) {
        if body >= to {
            return;
        }
        // Local functions after `where` and `let rec` are known in the whole value.
        let mut wheres = Vec::new();
        let mut at = body;
        while at < to {
            // `where finally` starts a proof.
            if self.text(at) == "where"
                && self.tokens[at].kind == Kind::Name
                && self.text(at + 1) != "finally"
            {
                wheres.push(at);
            }
            let rec = self.text(at) == "rec" && self.text(at - 1) == "let" && at + 1 < to;
            if rec && self.tokens[at + 1].kind == Kind::Name {
                let column = self.tokens[at - 1].column;
                let open = (body..at).rev().find(|o| self.pairs[*o] > at);
                let limit = open.map_or(to, |o| self.pairs[o]);
                let mut end = at + 2;
                while end < limit {
                    let token = &self.tokens[end];
                    if token.text == ";" || token.first && token.column <= column {
                        break;
                    }
                    end = self.pairs[end].max(end) + 1;
                }
                self.helper(owner.as_ref(), at + 1, at + 1, end.min(limit));
            }
            at += 1;
        }
        let fields = wheres.first() == Some(&body)
            && matches!(
                self.text(word),
                "instance" | "def" | "abbrev" | "theorem" | "lemma"
            );
        let mut parts = Vec::new();
        for (i, start) in wheres.iter().enumerate() {
            let end = wheres.get(i + 1).copied().unwrap_or(to);
            if i == 0 && fields {
                parts.push((start + 1, end, true));
                continue;
            }
            // Each local declaration starts in the same column.
            let column = self.tokens.get(start + 1).map_or(0, |t| t.column);
            let starts = |r: &Self, at: usize| {
                let token = &r.tokens[at];
                at == start + 1 || token.first && token.column == column
            };
            let mut at = start + 1;
            while at < end {
                let mut next = self.head(at, end).word + 1;
                while next < end && !starts(self, next) {
                    next = self.pairs[next].max(next) + 1;
                }
                let next = next.min(end);
                let name = self.head(at, next).word;
                if name < next && self.tokens[name].kind == Kind::Name && !keyword(self.text(name))
                {
                    self.helper(owner.as_ref(), at, name, next);
                }
                at = next;
            }
            parts.push((start + 1, end, false));
        }
        let end = wheres.first().copied().unwrap_or(to);
        if body < end {
            let from = body + usize::from(self.text(body) == ":=");
            let locals = self.locals.len();
            let mut walker = self.walker(context, How::Value);
            walker.expected = of.clone().map(|of| (from, of));
            walker.range(from, end);
            self.locals.truncate(locals);
        }
        for (from, to, fields) in parts {
            self.walker(context, How::Value)
                .fields(from, to, of.clone().filter(|_| fields));
        }
    }

    fn alias(&mut self, head: Head<'a>, at: usize, to: usize, context: usize) {
        let Some(value) = (at..to).find(|i| self.text(*i) == ":=") else {
            return;
        };
        let signature = self.signature(head.word, to);
        for name in at..value {
            let token = &self.tokens[name];
            if token.kind != Kind::Name {
                continue;
            }
            let own = plain(token.text);
            let full = match own.strip_prefix("_root_.") {
                Some(own) => own.to_owned(),
                None => join(&self.scopes.space, &own),
            };
            let new = Declared {
                kind: "function",
                name: full.rsplit('.').next().unwrap_or(&full).to_owned(),
                full,
                // Two names of one command have places of their own.
                start: if value == at + 1 { head.start } else { name },
                end: if value == at + 1 { to } else { name + 1 },
                signature: signature.clone(),
                head,
            };
            let parent = self.parent();
            let node = self.declare(&parent, new);
            if value == at + 1 {
                self.makes(head, node);
                if value + 2 == to {
                    let of = format!("={}", plain(self.text(value + 1)));
                    self.typed(node, (at, at), Written::default(), of.into(), context);
                }
            }
        }
        self.attributes(head, context);
        self.walker(context, How::Value).range(value + 1, to);
    }

    /// `extends A x, toB : B y`
    fn extends(&mut self, owner: Option<usize>, from: usize, to: usize, context: usize) {
        let id = owner.map(|o| self.nodes[o]["id"].clone());
        let mut at = from + 1;
        while at < to && self.text(at) != ":" {
            let mut end = at;
            while end < to && !matches!(self.text(end), "," | ":") {
                end = self.pairs[end].max(end) + 1;
            }
            // `toB : B y`
            if self.text(end) == ":"
                && end == at + 1
                && end + 1 < to
                && !matches!(self.text(end + 1), "Type" | "Prop" | "Sort")
            {
                at = end + 1;
                continue;
            }
            let end = end.min(to);
            let first = (at..end).find(|i| !matches!(self.text(*i), "(" | "@"));
            // `extends A x` or `extends A →+ B`
            let of = self.walker(context, How::Type).written(at, end);
            let named = !of.head.starts_with(' ');
            if let (Some(id), Some(first)) = (&id, first.filter(|_| !of.head.is_empty())) {
                let token = &self.tokens[first];
                self.refs.push(json!({
                    "fromNodeId": id, "referenceName": plain(of.head.trim()), "referenceKind": "extends",
                    "line": token.row + 1, "column": token.column, "context": context, "head": plain(&of.head),
                }));
                self.walker(context, How::Type)
                    .range(if named { first + 1 } else { at }, end);
            } else {
                self.walker(context, How::Type).range(at, end);
            }
            at = end + 1;
            if self.text(end) == ":" {
                break;
            }
        }
    }

    fn structure(&mut self, owner: usize, full: &str, body: usize, to: usize, context: usize) {
        if body >= to || !matches!(self.text(body), "where" | ":=") {
            return self.rest(body, to, context);
        }
        let id = self.nodes[owner]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut at = body + 1;
        // `make ::`
        let first = self.head(at, to).word;
        if self.text(first + 1) == "::" {
            let own = plain(self.text(first));
            let new = Declared {
                kind: "enum_member",
                full: join(full, &own),
                name: own,
                start: first,
                end: first + 1,
                head: self.head(at, to),
                ..Declared::default()
            };
            self.declare(&id, new);
            at = first + 2;
        } else {
            self.others.push(json!([join(full, "mk"), owner]));
        }
        let stop = (at..to).find(|i| self.text(*i) == "deriving").unwrap_or(to);
        let column = self.tokens.get(at).map_or(0, |t| t.column);
        while at < stop {
            let mut end = at + 1;
            let group = self.head(at, stop).word;
            while end < stop
                && (end <= group || !(self.tokens[end].first && self.tokens[end].column <= column))
            {
                if self.text(group) == "(" && end > self.pairs[group] && self.text(end) == "(" {
                    break;
                }
                end = self.pairs[end].max(end) + 1;
            }
            self.member(&id, full, at, end.min(stop), context);
            at = end;
        }
        self.rest(stop, to, context);
    }

    /// `x y : T`, `x (a : A) : T := v`, `(x : T)` or `x := v` in a structure.
    fn member(&mut self, owner: &str, full: &str, from: usize, to: usize, context: usize) {
        let head = self.head(from, to);
        let (mut at, mut to) = (head.word, to);
        if matches!(self.text(at), "(" | "{" | "[" | "⦃")
            && self.pairs[at] < to
            && self.pairs[at] > at
        {
            to = self.pairs[at];
            at += 1;
        }
        let mut names = at;
        while names < to && atomic(&self.tokens[names]) {
            names += 1;
        }
        let find = |r: &mut Self, text: &str| {
            r.walker(context, How::Type)
                .find(names, to, |t| t.text == text)
        };
        let value = find(self, ":=").unwrap_or(to);
        let colon = find(self, ":").filter(|c| *c < value);
        let locals = self.locals.len();
        let inner = self.inside(&join(full, "x"));
        self.attributes(head, inner);
        let ends = colon.unwrap_or(value);
        self.walker(inner, How::Type)
            .parameters(names.min(ends), ends);
        if let Some(colon) = colon {
            let signature = self.signature(at, value);
            let walker = self.walker(inner, How::Type);
            let mut of = walker.written(colon + 1, value);
            of.explicit += walker.explicit(names, colon);
            for name in at..names {
                let own = plain(self.text(name));
                let new = Declared {
                    kind: "field",
                    full: join(full, &own),
                    name: own,
                    start: if name == at { head.start } else { name },
                    end: to,
                    signature: signature.clone(),
                    head,
                };
                let node = self.declare(owner, new);
                self.typed(node, (at, at), of.clone(), Value::Null, inner);
            }
            self.walker(inner, How::Type).range(colon + 1, value);
        }
        if value < to {
            self.walker(inner, How::Value).range(value + 1, to);
        }
        self.locals.truncate(locals);
        if colon.is_some() {
            for name in at..names {
                self.locals.bind(self.text(name), None);
            }
        }
    }

    fn constructors(&mut self, owner: usize, full: &str, body: usize, to: usize, context: usize) {
        let id = self.nodes[owner]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut at = body + usize::from(matches!(self.text(body), "where" | ":="));
        while at < to {
            let start = self.head(at, to).word;
            let bar = self.text(start) == "|";
            if !bar || start >= to {
                break;
            }
            let head = self.head(start + 1, to);
            let mut end = head.word + 1;
            while end < to {
                let next = self.head(end, to);
                if self.text(end) == "deriving" || self.text(next.word) == "|" {
                    break;
                }
                end = self.pairs[end].max(end) + 1;
            }
            let end = end.min(to);
            let name = head.word;
            if name >= end || self.tokens[name].kind != Kind::Name {
                at = end;
                continue;
            }
            let own = plain(self.text(name));
            // The comment is in front of the bar.
            let mut own_head = head;
            own_head.doc = head.doc.or(self.head(at, to).doc);
            let new = Declared {
                kind: "enum_member",
                full: join(full, &own),
                name: own,
                start,
                end,
                signature: self.signature(name, end),
                head: own_head,
            };
            let node = self.declare(&id, new);
            let locals = self.locals.len();
            let walker = self.walker(context, How::Type);
            let colon = walker.find(name + 1, end, |t| t.text == ":").unwrap_or(end);
            let mut of = walker.written(colon + 1, end);
            of.explicit += walker.explicit(name + 1, colon);
            if colon == end {
                of.head = format!("_root_.{full}").into();
            }
            self.typed(node, (name, end), of, Value::Null, context);
            self.walker(context, How::Type).parameters(name + 1, colon);
            self.walker(context, How::Type).range(colon, end);
            self.locals.truncate(locals);
            at = end;
        }
        self.rest(at, to, context);
    }

    /// `deriving A, B` and what is unknown.
    fn rest(&mut self, from: usize, to: usize, context: usize) {
        self.walker(context, How::Type).range(from, to);
    }

    /// `module`, `prelude` and imports.
    fn header(&mut self) -> Value {
        let mut imports = Vec::new();
        let (mut module, mut prelude) = (false, false);
        let mut at = 0;
        let mut start = 0;
        let (mut public, mut meta) = (false, false);
        while at < self.tokens.len() {
            match self.text(at) {
                "module" => module = true,
                "prelude" => prelude = true,
                "public" => public = true,
                "meta" => meta = true,
                "import" => {
                    if self.text(at + 1) == "all" {
                        at += 1;
                    }
                    let Some(name) = self.tokens.get(at + 1).filter(|t| t.kind == Kind::Name)
                    else {
                        break;
                    };
                    let name = plain(name.text);
                    let new = Declared {
                        kind: "import",
                        name: name.clone(),
                        full: name.clone(),
                        start,
                        end: at + 2,
                        signature: self.signature(start, at + 2),
                        ..Declared::default()
                    };
                    let file = self.parent();
                    let line = self.tokens[start].row + 1;
                    let column = self.tokens[start].column;
                    self.declare(&file, new);
                    self.refs.push(json!({
                        "fromNodeId": file, "referenceName": name, "referenceKind": "imports",
                        "line": line, "column": column,
                    }));
                    imports.push(json!([name, public]));
                    (public, meta) = (false, false);
                    at += 1;
                    start = at + 1;
                    at += 1;
                    continue;
                }
                _ if self.tokens[at].kind == Kind::Doc => {}
                _ => break,
            }
            at += 1;
            if !public && !meta {
                start = at;
            }
        }
        json!({"module": module, "prelude": prelude, "imports": imports})
    }
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let tokens = lexer::tokens(source);
    let file_id = format!("file:{path}");
    let file = json!({
        "id": file_id, "kind": "file", "name": path.rsplit(['/', '\\']).next().unwrap_or(path),
        "qualifiedName": path, "filePath": path, "language": "lean", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    // Constructors have to be known before patterns are read.
    let mut constructors = FastMap::default();
    let mut kind = "";
    let any = source.contains("inductive");
    for (at, token) in tokens.iter().enumerate().filter(|_| any) {
        if token.kind == Kind::Name && command(token.text) {
            kind = token.text;
        }
        let bar = matches!(kind, "inductive" | "coinductive") && token.text == "|";
        if let Some(name) = tokens.get(at + 1).filter(|t| bar && t.kind == Kind::Name) {
            constructors.insert(name.text, ());
        }
    }
    // A bracket never reaches into the next command.
    let pairs = terms::pairs(&tokens);
    let mut reader = Reader {
        path,
        source,
        tokens: &tokens,
        pairs: &pairs,
        now,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
        scopes: Scopes::default(),
        locals: Locals::default(),
        uses: Vec::new(),
        helpers: Vec::new(),
        own: None,
        owner: None,
        mutual: Vec::new(),
        constructors,
        exports: Vec::new(),
        others: Vec::new(),
        types: Vec::new(),
        notations: Vec::new(),
        made: Vec::new(),
        longer: Vec::new(),
        hints: Vec::new(),
        variables: Vec::new(),
    };
    let mut lean = reader.header();
    reader.commands();
    reader.tell_made();

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = reader.nodes.into();
    result["edges"] = reader.edges.into();
    result["unresolvedReferences"] = reader.refs.into();
    if !hints {
        for site in result["unresolvedReferences"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            if let Some(site) = site.as_object_mut() {
                site.remove("context");
                site.remove("head");
            }
        }
        return Ok(result);
    }
    lean["contexts"] = reader.scopes.contexts.into();
    lean["exports"] = reader.exports.into();
    lean["others"] = reader.others.into();
    lean["types"] = reader.types.into();
    lean["notations"] = reader.notations.into();
    lean["made"] = reader.made.into();
    lean["longer"] = reader.longer.into();
    lean["hints"] = reader.hints.into();
    // Where each name is last declared here. A use above it can mean another declaration.
    let mut last: FastMap<String, u64> = FastMap::default();
    for node in result["nodes"].as_array().into_iter().flatten() {
        if let (Some(name), Some(line)) = (node["name"].as_str(), node["startLine"].as_u64()) {
            let line = (line).max(last.get(name).copied().unwrap_or(0));
            last.insert(name.to_owned(), line);
        }
    }
    let mut uses = Uses::new(&result);
    let nodes = result["nodes"].as_array().unwrap_or_default();
    let names: Vec<_> = nodes.iter().map(|node| node["name"].as_str()).collect();
    // Sites of uses whose facts do not depend on their place, with the last line that
    // declares a part of the name.
    let mut sites: FastMap<_, (usize, u64)> = FastMap::default();
    for used in &reader.uses {
        let name = || match used.helper {
            Some(number) => format!("_root_.{}", reader.helpers[number]),
            None => plain(used.name),
        };
        // The declarations of a `mutual` block see each other.
        let mutual = reader
            .mutual
            .iter()
            .find(|(from, to)| (*from..=*to).contains(&used.row));
        let row = used.row as u64 + 1;
        let end = mutual.map_or(row, |(_, to)| *to as u64 + 1);
        let place = (row, used.column as u64);
        // The list of uses keeps what is known at its address.
        let of = used.of.as_ref().map(Rc::as_ptr);
        let key = (used.name, of, used.how as u8, used.context);
        // Not its own name, as far as can be seen without its quotes.
        let other = |own: usize| {
            let tail = used.name.rsplit('.').next();
            !used.name.contains('«') && names.get(own).copied().flatten() != tail
        };
        let simple = used.helper.is_none() && used.own.is_none_or(other);
        let site = sites.get(&key).filter(|_| simple);
        if let Some((site, _)) = site.filter(|(_, line)| *line <= end) {
            uses.again(*site, place);
            continue;
        }
        let name = name();
        let parts = name.split('.').filter_map(|part| last.get(part).copied());
        let line = parts.max().unwrap_or(0);
        let later = used.helper.is_none() && line > end;
        let mut facts = vec![("context", Value::from(used.context))];
        if let Some(of) = &used.of {
            facts.push(("of", of.value()));
        }
        if used.how == How::Pattern {
            facts.push(("pattern", true.into()));
        }
        if later {
            facts.push(("before", end.into()));
        }
        if let Some(own) = used.own {
            if names[own] == name.rsplit('.').next() {
                facts.push(("not", own.into()));
            }
        }
        let kind = if used.how == How::Value {
            "calls"
        } else {
            "references"
        };
        let site = uses.add(kind, &name, &facts, place);
        if let Some(site) = site.filter(|_| simple && !later) {
            sites.insert(key, (site, line));
        }
    }
    uses.finish(&mut result);
    result["lean"] = lean;
    Ok(result)
}
