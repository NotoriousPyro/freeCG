// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Functions, classes, aliases and Pester tests of PowerShell, and what they use.
//!
//! PowerShell reads a line as an expression or as a command, by how it begins. This reader
//! does the same and skips what it does not know, so a file with errors still gives the rest.
//! `file["powershell"]` keeps for the resolver what the file declares and which files it loads.

mod declare;
mod path;

use crate::files::{FastMap, FastSet};
use crate::sheet::Sheet;
use crate::value::{json, Map, Value};

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 150;

/// What is known about the value of an expression.
#[derive(Clone, Debug, Default, PartialEq)]
enum Val {
    #[default]
    None,
    /// The words of a type, as in `[Foo]`.
    Type(String),
    /// The type of an object, and the members that lead on from it.
    Object(String, Vec<String>),
    /// As `Object`, but from a static member.
    Static(String, Vec<String>),
    /// A file or folder from the folder of this file, or from where the program runs.
    Path(bool, String),
    Text(String),
    /// `$MyInvocation` and `$MyInvocation.MyCommand`.
    Invocation,
}

#[derive(Default)]
struct Arg {
    /// The parameter in front of it in lower case, without `-`.
    param: Option<String>,
    text: String,
    val: Val,
    at: usize,
}

struct Reader<'a> {
    sheet: Sheet<'a>,
    text: &'a str,
    src: &'a [u8],
    at: usize,
    owner: usize,
    /// Position in `classes`, plus one.
    class: usize,
    /// Functions that enclose this place.
    inside: usize,
    depth: usize,
    /// Values of variables, one map for each function.
    scopes: Vec<FastMap<String, (Val, bool)>>,
    /// The scope of the function. Those behind it are of blocks and only hold parameters.
    floor: usize,
    functions: Vec<Value>,
    classes: Vec<Value>,
    aliases: Vec<Value>,
    loads: Vec<Value>,
    /// Names of the Pester blocks around this place.
    blocks: Vec<String>,
    /// Where the script blocks of the file start and end.
    areas: Vec<(usize, usize)>,
    /// The script blocks around this place, by their position in `areas`. `None` is the file.
    open: Vec<Option<usize>>,
    /// The next script block declares for the block around it, as `BeforeAll` does.
    lift: bool,
}

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

const KEYWORDS: &[&str] = &[
    "if",
    "elseif",
    "else",
    "while",
    "until",
    "do",
    "for",
    "foreach",
    "switch",
    "try",
    "catch",
    "finally",
    "trap",
    "begin",
    "process",
    "end",
    "dynamicparam",
    "clean",
    "data",
    "param",
    "parallel",
    "sequence",
    "inlinescript",
];

/// Commands that take the name of a command, with the parameter for it.
const NAMING: &[(&str, &str)] = &[
    ("mock", "commandname"),
    ("assert-mockcalled", "commandname"),
    ("get-command", "name"),
    ("gcm", "name"),
    ("export-modulemember", "function"),
];

impl<'a> Reader<'a> {
    fn peek(&self) -> u8 {
        self.src.get(self.at).copied().unwrap_or(0)
    }

    fn ahead(&self, by: usize) -> u8 {
        self.src.get(self.at + by).copied().unwrap_or(0)
    }

    fn done(&self) -> bool {
        self.at >= self.src.len()
    }

    fn slice(&self, from: usize) -> &'a str {
        self.text
            .get(from..self.at.min(self.src.len()))
            .unwrap_or_default()
    }

    /// Skip blanks and comments, with `lines` also line ends.
    fn blank(&mut self, lines: bool) {
        loop {
            match self.peek() {
                b' ' | b'\t' | b'\r' => self.at += 1,
                b'\n' if lines => self.at += 1,
                b'`' if self.ahead(1) == b'\n' => self.at += 2,
                b'`' if self.ahead(1) == b'\r' && self.ahead(2) == b'\n' => self.at += 3,
                b'<' if self.ahead(1) == b'#' => {
                    let end = self.text.get(self.at..).and_then(|t| t.find("#>"));
                    self.at = end.map_or(self.src.len(), |end| self.at + end + 2);
                }
                b'#' => {
                    while !self.done() && self.peek() != b'\n' {
                        self.at += 1;
                    }
                }
                0xc2 if self.ahead(1) == 0xa0 => self.at += 2,
                _ => return,
            }
        }
    }

    fn name(&mut self) -> &'a str {
        let from = self.at;
        while word(self.peek()) {
            self.at += 1;
        }
        self.slice(from)
    }

    /// Statements up to `end`, which is taken too.
    fn statements(&mut self, end: u8) {
        self.depth += 1;
        loop {
            self.blank(true);
            if self.done() {
                break;
            }
            let c = self.peek();
            if c == end {
                self.at += 1;
                break;
            }
            // Something that this reader does not know must not end a block too late.
            if c == b';' || matches!(c, b')' | b'}' | b']' | b',' | b'|') {
                self.at += 1;
                continue;
            }
            let from = self.at;
            if self.depth > DEPTH {
                self.at = self.src.len();
                break;
            }
            self.statement();
            if self.at == from {
                self.at += 1;
            }
        }
        self.depth -= 1;
    }

    fn block(&mut self) -> bool {
        self.blank(true);
        let open = self.peek() == b'{';
        if open {
            self.at += 1;
            self.statements(b'}');
        }
        open
    }

    fn statement(&mut self) -> Val {
        let from = self.at;
        if self.peek() == b':' && word(self.ahead(1)) {
            // A label of a loop.
            self.at += 1;
            self.name();
            self.blank(true);
        }
        if self.peek().is_ascii_alphabetic() {
            let name = self.name().to_ascii_lowercase();
            let next = self.peek();
            let whole = !matches!(next, b'-' | b'.' | b'\\' | b'/' | b':' | b'*' | b'+' | b'$');
            if whole && self.keyword(&name, from) {
                return Val::None;
            }
            self.at = from;
        }
        self.pipeline()
    }

    /// Read a statement that begins with a keyword.
    fn keyword(&mut self, name: &str, from: usize) -> bool {
        match name {
            "function" | "filter" | "workflow" | "configuration" => return self.function(from),
            "class" => return self.class(from),
            "enum" => return self.enumeration(from),
            "using" => {
                self.blank(false);
                let what = self.name().to_ascii_lowercase();
                self.blank(false);
                let arg = self.argument(None);
                if what == "module" {
                    self.load(&arg, "using");
                }
                return matches!(&*what, "module" | "namespace" | "assembly");
            }
            "return" | "throw" | "exit" => {
                self.blank(false);
                if !matches!(self.peek(), b'\n' | b';' | b'}' | b')' | 0) {
                    self.statement();
                }
                return true;
            }
            "break" | "continue" => {
                self.blank(false);
                self.name();
                return true;
            }
            _ if !KEYWORDS.contains(&name) => return false,
            _ => {}
        }
        let mark = self.at;
        self.blank(true);
        while self.peek() == b'-' && matches!(name, "switch" | "foreach") {
            // `switch -Regex -File $path`
            self.at += 1;
            let flag = self.name().to_ascii_lowercase();
            self.blank(true);
            if flag == "file" || flag == "throttlelimit" {
                self.argument(None);
                self.blank(true);
            }
        }
        if name == "data" && word(self.peek()) {
            self.name();
            self.blank(true);
        }
        let next = self.peek();
        let fits = match name {
            "catch" | "trap" => matches!(next, b'{' | b'['),
            "if" | "elseif" | "while" | "until" | "for" | "foreach" | "param" => next == b'(',
            "switch" => next == b'(' || next == b'{',
            _ => next == b'{',
        };
        if !fits {
            self.at = mark;
            return false;
        }
        while self.peek() == b'[' {
            self.type_literal();
            self.blank(true);
            if self.peek() == b',' {
                self.at += 1;
                self.blank(true);
            }
        }
        match name {
            "param" => {
                self.parameters();
                return true;
            }
            "foreach" => self.each(),
            _ if self.peek() == b'(' => {
                self.at += 1;
                self.statements(b')');
            }
            _ => {}
        }
        if name == "switch" {
            self.blank(true);
            if self.peek() == b'{' {
                self.at += 1;
                self.clauses();
            }
        } else if name != "until" {
            let mark = self.at;
            if !self.block() {
                self.at = mark;
            }
        }
        true
    }

    /// `($x in $list)`
    fn each(&mut self) {
        self.at += 1;
        self.blank(true);
        let mark = self.at;
        if self.peek() == b'$' {
            self.at += 1;
            let name = self.name().to_ascii_lowercase();
            self.blank(true);
            if self.name().eq_ignore_ascii_case("in") {
                self.blank(true);
                let val = self.statement();
                let val = match val {
                    Val::Object(t, mut steps) => {
                        steps.push("[]".into());
                        Val::Object(t, steps)
                    }
                    Val::Static(t, mut steps) => {
                        steps.push("[]".into());
                        Val::Static(t, steps)
                    }
                    _ => Val::None,
                };
                self.assign(&name, val, false);
                return self.statements(b')');
            }
        }
        self.at = mark;
        self.statements(b')');
    }

    /// The body of a `switch`.
    fn clauses(&mut self) {
        loop {
            self.blank(true);
            match self.peek() {
                0 => return,
                b'}' => {
                    self.at += 1;
                    return;
                }
                b'{' => {
                    self.block();
                }
                b';' => self.at += 1,
                _ => {
                    let from = self.at;
                    self.argument(None);
                    if self.at == from {
                        self.at += 1;
                    }
                }
            }
        }
    }

    fn pipeline(&mut self) -> Val {
        let mut first = None;
        loop {
            self.blank(first.is_some());
            let val = self.element();
            let lone = first.is_none();
            first.get_or_insert(val);
            self.blank(false);
            let (a, b) = (self.peek(), self.ahead(1));
            if a == b'|' && b == b'|' || a == b'&' && b == b'&' {
                self.at += 2;
            } else if a == b'|' {
                self.at += 1;
            } else {
                if a == b'\n' && self.continued() {
                    first = Some(Val::None);
                    continue;
                }
                if a == b'&' {
                    self.at += 1;
                }
                return first.filter(|_| lone).unwrap_or_default();
            }
        }
    }

    /// Whether the next line begins with `|`, which goes on with this pipeline.
    fn continued(&mut self) -> bool {
        let mark = self.at;
        self.blank(true);
        if self.peek() == b'|' {
            self.at += if self.ahead(1) == b'|' { 2 } else { 1 };
            return true;
        }
        self.at = mark;
        false
    }

    fn element(&mut self) -> Val {
        let (c, next) = (self.peek(), self.ahead(1));
        match c {
            b'&' | b'.' if matches!(next, b' ' | b'\t' | b'"' | b'\'' | b'$' | b'(' | b'{') => {
                self.at += 1;
                self.blank(false);
                self.invoke(c == b'.')
            }
            b'.' if next == b'\\' || next == b'/' || next == b'.' => self.command(),
            b'0'..=b'9' if self.numeral() => self.expression(true),
            b'$' | b'@' | b'(' | b'[' | b'{' | b'"' | b'\'' | b'-' | b'+' | b'!' | b',' | b'.' => {
                self.expression(true)
            }
            _ => self.command(),
        }
    }

    /// Whether a number stands here, and not a command such as `7z`.
    fn numeral(&self) -> bool {
        let rest = &self.src[self.at..];
        let end = rest.iter().position(|c| !word(*c) && *c != b'.');
        let text = rest[..end.unwrap_or(rest.len())].to_ascii_lowercase();
        text.starts_with(b"0x")
            || text.iter().all(|c| b"0123456789.ekmgtpbldn".contains(c)) && !text.ends_with(b"n.")
    }

    /// Operands and operators up to the end of the statement or bracket. With `assigns` also
    /// the statement behind `=`.
    fn expression(&mut self, assigns: bool) -> Val {
        let mut only = Val::None;
        let mut count = 0;
        let mut cast = None;
        let mut target: Option<String> = None;
        // After an operator the next line goes on.
        let mut open = true;
        loop {
            self.blank(open);
            let (c, next) = (self.peek(), self.ahead(1));
            let from = self.at;
            match c {
                0 | b'\n' | b';' | b')' | b'}' | b']' | b'|' => break,
                b'&' if next == b'&' || !open => break,
                b'=' if assigns => {
                    self.at += 1;
                    return self.assigned(target, cast);
                }
                b'+' | b'-' | b'*' | b'/' | b'%' if next == b'=' && assigns => {
                    self.at += 2;
                    self.blank(true);
                    self.statement();
                    return Val::None;
                }
                b'?' if next == b'?' && self.ahead(2) == b'=' && assigns => {
                    self.at += 3;
                    self.blank(true);
                    self.statement();
                    return Val::None;
                }
                b'[' if open => {
                    let (name, _) = self.type_literal();
                    if self.src[self.at..].starts_with(b"::") {
                        only = self.members(Val::Type(name));
                        count += 1;
                        open = false;
                    } else {
                        only = Val::Type(name.clone());
                        // `[Foo]$x`, or the type itself as in `-is [Foo]`.
                        cast.get_or_insert(name);
                        self.blank(false);
                        open =
                            matches!(self.peek(), b'$' | b'(' | b'@' | b'[' | b'"' | b'\'' | b'{')
                                || self.peek().is_ascii_digit();
                        if !open {
                            count += 1;
                        }
                    }
                }
                b'$' | b'@' | b'(' | b'{' | b'"' | b'\'' => {
                    let val = self.operand();
                    let plain = self.slice(from);
                    if count == 0 && target.is_none() {
                        target = variable(plain);
                    }
                    only = val;
                    count += 1;
                    open = false;
                }
                b'-' if next.is_ascii_alphabetic() => {
                    self.at += 1;
                    self.name();
                    open = true;
                    count += 1;
                }
                _ if word(c) => {
                    while word(self.peek()) || self.peek() == b'.' && word(self.ahead(1)) {
                        self.at += 1;
                    }
                    count += 1;
                    open = false;
                }
                _ => {
                    self.at += 1;
                    open = true;
                    count += 1;
                }
            }
        }
        match (count, cast) {
            (1, Some(name)) if !matches!(only, Val::Type(_)) => Val::Object(name, Vec::new()),
            (1, _) => only,
            _ => Val::None,
        }
    }

    /// What stands behind `=`.
    fn assigned(&mut self, target: Option<String>, cast: Option<String>) -> Val {
        self.blank(true);
        let from = self.at;
        let val = self.statement();
        if let Some(name) = target {
            // `$x = foo | bar` and `$x = if` have no value that is known.
            let known = self.at > from;
            match cast {
                Some(name_of) if !matches!(val, Val::Path(..)) => {
                    self.assign(&name, Val::Object(name_of, Vec::new()), true)
                }
                _ => self.assign(&name, if known { val } else { Val::None }, false),
            }
        }
        Val::None
    }

    fn assign(&mut self, name: &str, val: Val, typed: bool) {
        let name = name.to_ascii_lowercase();
        let at = if name.starts_with("script:") || name.starts_with("global:") {
            0
        } else {
            self.floor
        };
        self.assign_at(at, &name, val, typed);
    }

    pub(self) fn assign_at(&mut self, at: usize, name: &str, val: Val, typed: bool) {
        let name = name.rsplit(':').next().unwrap_or_default();
        let scope = &mut self.scopes[at];
        match scope.get_mut(name) {
            // A variable with a type keeps it.
            Some((_, true)) if !typed => {}
            Some(known) if known.0 != val => *known = (if typed { val } else { Val::None }, typed),
            Some(_) => {}
            None => {
                scope.insert(name.into(), (val, typed));
            }
        }
    }

    fn value_of(&self, name: &str) -> Val {
        let name = name.to_ascii_lowercase();
        match &*name {
            "this" if self.class > 0 => {
                let class = self.classes[self.class - 1][0].as_str().unwrap_or_default();
                return Val::Object(class.into(), Vec::new());
            }
            "psscriptroot" => return Val::Path(true, String::new()),
            "pscommandpath" => return Val::Path(true, self.file_name().into()),
            "myinvocation" => return Val::Invocation,
            _ => {}
        }
        let name = name.rsplit(':').next().unwrap_or_default();
        let found = self.scopes.iter().rev().find_map(|scope| scope.get(name));
        found.map(|(val, _)| val.clone()).unwrap_or_default()
    }

    fn file_name(&self) -> &'a str {
        self.sheet.path.rsplit('/').next().unwrap_or_default()
    }

    /// A value and the members, indexes and arguments that follow it at once.
    fn operand(&mut self) -> Val {
        let val = match (self.peek(), self.ahead(1)) {
            (b'$', b'(') | (b'@', b'(') => {
                self.at += 2;
                self.statements(b')');
                Val::None
            }
            (b'$', _) => self.variable(),
            (b'@', b'{') => {
                self.at += 2;
                self.table();
                Val::None
            }
            (b'@', b'"' | b'\'') => {
                self.document();
                Val::None
            }
            (b'@', _) => {
                self.at += 1;
                self.name();
                Val::None
            }
            (b'(', _) => {
                self.at += 1;
                self.blank(true);
                if self.peek() == b')' {
                    self.at += 1;
                    return Val::None;
                }
                let val = self.statement();
                self.blank(true);
                let lone = self.peek() == b')';
                self.statements(b')');
                if lone {
                    val
                } else {
                    Val::None
                }
            }
            (b'{', _) => {
                self.at += 1;
                self.scopes.push(FastMap::default());
                let own = !std::mem::take(&mut self.lift);
                if own {
                    self.areas.push((self.at, self.src.len()));
                }
                let area = match own {
                    true => Some(self.areas.len() - 1),
                    false => self.open.last().copied().flatten(),
                };
                self.open.push(area);
                self.statements(b'}');
                self.open.pop();
                if let Some(area) = area.filter(|_| own) {
                    self.areas[area].1 = self.at;
                }
                self.scopes.pop();
                Val::None
            }
            _ => match self.quoted() {
                Val::None => Val::Object("string".into(), Vec::new()),
                val => val,
            },
        };
        self.members(val)
    }

    fn variable(&mut self) -> Val {
        let from = self.at;
        self.at += 1;
        if self.peek() == b'{' {
            while !self.done() && self.peek() != b'}' {
                self.at += 1;
            }
            self.at += 1;
        } else if matches!(self.peek(), b'$' | b'?' | b'^') {
            self.at += 1;
        } else {
            while word(self.peek())
                || self.peek() == b':' && word(self.ahead(1)) && self.ahead(1) != b':'
            {
                self.at += 1;
            }
        }
        let name = self.slice(from + 1).trim_matches(['{', '}']);
        // `${function:Get-Foo}` is the body of a function.
        let front = name.get(..9).unwrap_or_default();
        if front.eq_ignore_ascii_case("function:") {
            self.command_use("references", &name[9..], from);
        }
        self.value_of(name)
    }

    fn members(&mut self, mut val: Val) -> Val {
        loop {
            let (c, next) = (self.peek(), self.ahead(1));
            let safe = c == b'?' && next == b'.';
            if safe {
                self.at += 1;
            }
            let fixed = c == b':' && next == b':';
            if fixed
                || safe
                || c == b'.' && (word(next) || matches!(next, b'"' | b'\'' | b'$' | b'('))
            {
                self.at += if fixed { 2 } else { 1 };
                self.blank(fixed);
                let at = self.at;
                let name = match self.peek() {
                    b'"' | b'\'' => match self.quoted() {
                        Val::Text(text) => text,
                        _ => String::new(),
                    },
                    b'$' => {
                        self.variable();
                        String::new()
                    }
                    b'(' => {
                        self.at += 1;
                        self.statements(b')');
                        String::new()
                    }
                    _ => self.name().to_owned(),
                };
                val = if self.peek() == b'(' {
                    self.at += 1;
                    let args = self.arguments();
                    self.called(val, &name, fixed, args, at)
                } else if self.peek() == b'{' && !name.is_empty() {
                    // `.ForEach{ }`
                    self.block();
                    Val::None
                } else {
                    self.member(val, &name, fixed, at)
                };
            } else if c == b'[' && !matches!(val, Val::Type(_)) {
                self.at += 1;
                self.statements(b']');
                val = match val {
                    Val::Object(t, mut steps) => {
                        steps.push("[]".into());
                        Val::Object(t, steps)
                    }
                    _ => Val::None,
                };
            } else {
                return val;
            }
        }
    }

    /// The arguments of a method. Returns the values.
    fn arguments(&mut self) -> Vec<Val> {
        let mut args = Vec::new();
        self.depth += 1;
        if self.depth > DEPTH {
            self.at = self.src.len();
        }
        loop {
            self.blank(true);
            match self.peek() {
                0 => break,
                b')' => {
                    self.at += 1;
                    break;
                }
                b',' => self.at += 1,
                _ => {
                    let from = self.at;
                    args.push(self.one());
                    if self.at == from {
                        self.at += 1;
                    }
                }
            }
        }
        self.depth -= 1;
        args
    }

    /// An expression up to a comma.
    fn one(&mut self) -> Val {
        let mut only = Val::None;
        let mut count = 0;
        loop {
            self.blank(true);
            let c = self.peek();
            match c {
                0 | b',' | b')' | b'}' | b']' | b';' | b'|' => {
                    if c == b'|' {
                        self.at += 1;
                        self.statement();
                    }
                    break;
                }
                b'[' => {
                    let (name, _) = self.type_literal();
                    only = self.members(Val::Type(name));
                    count += usize::from(!matches!(only, Val::Type(_)));
                }
                b'$' | b'@' | b'(' | b'{' | b'"' | b'\'' => {
                    only = self.operand();
                    count += 1;
                }
                b'-' if self.ahead(1).is_ascii_alphabetic() => {
                    self.at += 1;
                    self.name();
                    count += 1;
                }
                _ if word(c) => {
                    self.name();
                    count += 1;
                }
                _ => {
                    self.at += 1;
                    count += 1;
                }
            }
        }
        if count < 2 {
            only
        } else {
            Val::None
        }
    }

    fn step(val: &Val, step: String) -> Val {
        let on = |steps: &Vec<String>| {
            let mut steps = steps.clone();
            steps.push(step.clone());
            steps
        };
        match val {
            Val::Object(t, steps) if steps.len() < 6 => Val::Object(t.clone(), on(steps)),
            Val::Static(t, steps) if steps.len() < 6 => Val::Static(t.clone(), on(steps)),
            Val::Type(t) => Val::Static(t.clone(), vec![step]),
            _ => Val::None,
        }
    }

    fn member(&mut self, val: Val, name: &str, fixed: bool, at: usize) -> Val {
        if name.is_empty() {
            return Val::None;
        }
        if matches!(val, Val::Invocation) {
            return match &*name.to_ascii_lowercase() {
                "mycommand" => Val::Invocation,
                "path" | "definition" | "source" => Val::Path(true, self.file_name().into()),
                _ => Val::None,
            };
        }
        if let (true, Val::Type(t)) = (fixed, &val) {
            let facts = json!({"want": "static", "type": t.as_str()});
            self.sheet
                .add_use(self.owner, "references", name, facts, at);
        }
        Self::step(&val, name.to_ascii_lowercase())
    }

    fn called(&mut self, val: Val, name: &str, fixed: bool, args: Vec<Val>, at: usize) -> Val {
        if name.is_empty() {
            return Val::None;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(path) = path::method(&val, &lower, &args) {
            return path;
        }
        let count = args.len();
        let kinds = args.iter().map(|arg| match arg {
            Val::Text(_) => "string".into(),
            Val::Object(t, steps) if steps.is_empty() => t.to_lowercase().into(),
            // Mostly a member of an enum.
            Val::Static(t, steps) if steps.len() == 1 => t.to_lowercase().into(),
            _ => Value::Null,
        });
        let kinds: Vec<Value> = kinds.collect();
        match &val {
            Val::Type(t) if fixed && lower == "new" => {
                let facts = json!({"want": "type"});
                self.sheet.add_use(self.owner, "instantiates", t, facts, at);
                return Val::Object(t.clone(), Vec::new());
            }
            Val::Type(t) => {
                let facts = json!({"want": "method", "type": t.as_str(), "static": true, "count": count, "kinds": kinds});
                self.sheet.add_use(self.owner, "calls", name, facts, at);
            }
            Val::Object(t, steps) | Val::Static(t, steps) => {
                let own = matches!(val, Val::Object(..));
                let mut facts =
                    json!({"want": "method", "type": t.as_str(), "count": count, "kinds": kinds});
                if !steps.is_empty() {
                    facts["steps"] = steps
                        .iter()
                        .map(|s| Value::from(&**s))
                        .collect::<Vec<_>>()
                        .into();
                    if !own {
                        facts["from"] = "static".into();
                    }
                }
                self.sheet.add_use(self.owner, "calls", name, facts, at);
            }
            _ => {}
        }
        Self::step(&val, format!("{lower}()"))
    }

    /// `@{ key = value }`
    fn table(&mut self) {
        self.depth += 1;
        loop {
            self.blank(true);
            match self.peek() {
                0 => break,
                b'}' => {
                    self.at += 1;
                    break;
                }
                b';' | b'=' => self.at += 1,
                _ if self.depth > DEPTH => self.at = self.src.len(),
                _ => {
                    let from = self.at;
                    self.key();
                    self.blank(false);
                    if self.peek() == b'=' {
                        self.at += 1;
                        self.blank(true);
                        self.statement();
                    }
                    if self.at == from {
                        self.at += 1;
                    }
                }
            }
        }
        self.depth -= 1;
    }

    /// The key of an entry, if it is plain.
    fn key(&mut self) -> Option<String> {
        match self.peek() {
            b'"' | b'\'' | b'$' | b'(' | b'@' => match self.operand() {
                Val::Text(text) => Some(text),
                _ => None,
            },
            b'[' => {
                self.type_literal();
                None
            }
            _ => {
                let from = self.at;
                while word(self.peek()) || matches!(self.peek(), b'-' | b'.') {
                    self.at += 1;
                }
                Some(self.slice(from).to_owned())
            }
        }
    }

    /// A string in quotes.
    fn quoted(&mut self) -> Val {
        let quote = self.peek();
        self.at += 1;
        let from = self.at;
        if quote == b'\'' {
            while !self.done() {
                if self.peek() == b'\'' {
                    if self.ahead(1) != b'\'' {
                        break;
                    }
                    self.at += 1;
                }
                self.at += 1;
            }
            let text = self.slice(from);
            self.at += 1;
            return path::text(text);
        }
        let inner = self.interpolated(from, |r| {
            if r.peek() == b'"' && r.ahead(1) == b'"' {
                r.at += 1;
                return false;
            }
            r.peek() == b'"'
        });
        self.at += 1;
        path::expand(inner, &|name| self.value_of(name))
    }

    /// Text up to `end` with variables and expressions in it.
    fn interpolated(&mut self, from: usize, end: impl Fn(&mut Self) -> bool) -> &'a str {
        while !self.done() && !end(self) {
            match (self.peek(), self.ahead(1)) {
                (b'`', _) => self.at += 2,
                (b'$', b'(') => {
                    self.at += 2;
                    self.statements(b')');
                }
                _ => self.at += 1,
            }
        }
        self.at = self.at.min(self.src.len());
        self.slice(from)
    }

    /// A string between `@"` and `"@` on lines of their own.
    fn document(&mut self) {
        let quote = self.ahead(1);
        self.at += 2;
        let from = self.at;
        let end = move |r: &mut Self| {
            r.peek() == quote && r.ahead(1) == b'@' && r.at > 0 && r.src[r.at - 1] == b'\n'
        };
        if quote == b'"' {
            self.interpolated(from, end);
        } else {
            while !self.done() && !end(self) {
                self.at += 1;
            }
        }
        self.at += 2;
    }

    /// `[Name]`, or an attribute with arguments. Returns the name and whether it is one.
    fn type_literal(&mut self) -> (String, bool) {
        self.at += 1;
        self.blank(true);
        let from = self.at;
        let mut depth = 0;
        while !self.done() {
            match self.peek() {
                b'[' => depth += 1,
                b']' if depth == 0 => break,
                b']' => depth -= 1,
                b'(' => {
                    let name = self.slice(from).trim().to_owned();
                    self.at += 1;
                    self.arguments();
                    while !self.done() && self.peek() != b']' {
                        self.at += 1;
                    }
                    self.at += 1;
                    self.types(&name, from);
                    return (name, true);
                }
                b'\n' if depth == 0 => break,
                _ => {}
            }
            self.at += 1;
        }
        let name = self.slice(from).trim().to_owned();
        self.at += 1;
        // The call of a constructor is a use of its own.
        let rest = &self.src[self.at.min(self.src.len())..];
        if name.contains('[')
            || !rest
                .get(..6)
                .is_some_and(|r| r.eq_ignore_ascii_case(b"::new("))
        {
            self.types(&name, from);
        }
        (name, false)
    }

    /// Uses of all types in a name such as `List[Foo]`.
    fn types(&mut self, name: &str, at: usize) {
        for part in name.split(['[', ']', ',', ' ']) {
            if !part.is_empty() && !part.contains(['.', '$', '(']) {
                let to = at + (part.as_ptr() as usize - name.as_ptr() as usize);
                let facts = json!({"want": "type"});
                self.sheet
                    .add_use(self.owner, "references", part, facts, to);
            }
        }
    }

    /// The command behind `&` or `.`.
    fn invoke(&mut self, dot: bool) -> Val {
        if self.peek() == b'{' {
            self.at += 1;
            self.statements(b'}');
            self.tail();
            return Val::None;
        }
        if !matches!(self.peek(), b'$' | b'(' | b'"' | b'\'' | b'@') {
            return self.command_as(dot);
        }
        let arg = self.argument(None);
        if dot {
            self.load(&arg, "dot");
        } else if matches!(arg.val, Val::Path(..)) {
            self.run(&arg.val, arg.at);
        } else if let Val::Text(name) = &arg.val {
            match name.contains(['/', '\\']) {
                true => self.run(&arg.val, arg.at),
                false => self.command_use("calls", name, arg.at + 1),
            }
        }
        self.tail();
        Val::None
    }

    /// A script that runs.
    fn run(&mut self, val: &Val, at: usize) {
        let Some((anchored, path)) = path::file(val) else {
            return;
        };
        let name = path.rsplit('/').next().unwrap_or_default().to_owned();
        let facts = json!({"want": "file", "path": path, "anchored": anchored});
        self.sheet.add_use(self.owner, "calls", &name, facts, at);
    }

    /// A file that is loaded into this one.
    fn load(&mut self, arg: &Arg, how: &str) {
        let val = match &arg.val {
            Val::None if !arg.text.contains(['$', '(']) => Val::Text(arg.text.clone()),
            val => val.clone(),
        };
        let Some((anchored, path)) = path::file(&val) else {
            return;
        };
        if how != "dot" && !anchored && !path.contains(['/', '.']) {
            // The name of a module, which can be one of the project.
            let facts = json!({"want": "module"});
            self.sheet
                .add_use(self.owner, "imports", &path, facts, arg.at);
            self.loads.push(json!([path, anchored, "module"]));
            return;
        }
        let name = path.rsplit('/').next().unwrap_or_default().to_owned();
        let facts = json!({"want": "file", "path": path.as_str(), "anchored": anchored});
        self.sheet
            .add_use(self.owner, "imports", &name, facts, arg.at);
        self.loads.push(json!([path, anchored, how]));
    }

    fn command_use(&mut self, kind: &str, name: &str, at: usize) {
        // `Module\Command`
        let short = name.rsplit('\\').next().unwrap_or(name);
        let short = short.rsplit(':').next().unwrap_or(short);
        let plain = |c: char| c.is_alphanumeric() || "-_.+?!%".contains(c);
        if short.is_empty() || !short.chars().all(plain) || short.starts_with('-') {
            return;
        }
        let at = at + name.len() - short.len();
        let mut facts = json!({"want": "command"});
        if short.len() < name.len() && name.contains('\\') {
            facts["module"] = name[..name.len() - short.len() - 1].into();
        }
        self.sheet.add_use(self.owner, kind, short, facts, at);
    }

    fn command(&mut self) -> Val {
        self.command_as(false)
    }

    fn command_as(&mut self, dot: bool) -> Val {
        let arg = self.argument(None);
        let (name, at) = (arg.text.clone(), arg.at);
        if name.is_empty() {
            // Something that is no command. Go on behind it.
            self.at += 1;
            return Val::None;
        }
        let lower = name.to_ascii_lowercase();
        if dot {
            self.load(&arg, "dot");
        } else if name.contains(['/', '\\']) && (name.starts_with('.') || lower.ends_with(".ps1")) {
            self.run(&path::text(&name), at);
        } else {
            self.command_use("calls", &name, at);
        }
        let pester = self.pester(&lower, at);
        self.lift = matches!(&*lower, "beforeall" | "beforeeach" | "beforediscovery");
        let args = self.tail();
        self.lift = false;
        if let Some((owner, node)) = pester {
            self.owner = owner;
            if node > 0 {
                self.sheet.end(node, self.at);
            } else {
                self.blocks.pop();
            }
        }
        self.special(&lower, &args)
    }

    /// Enter a block of a Pester test. Returns the owner before it and the node of the test.
    fn pester(&mut self, name: &str, at: usize) -> Option<(usize, usize)> {
        if !matches!(name, "describe" | "context" | "it") {
            return None;
        }
        self.blank(false);
        let mark = self.at;
        if self.peek() == b'-' {
            self.at += 1;
            self.name();
            self.blank(false);
        }
        let quoted = matches!(self.peek(), b'"' | b'\'');
        let from = self.at + 1;
        if quoted {
            // Only its text is wanted here.
            let quote = self.peek();
            self.at += 1;
            while !self.done() && self.peek() != quote && self.peek() != b'\n' {
                self.at += 1;
            }
        }
        let title = self.slice(from.min(self.at)).to_owned();
        self.at = mark;
        if !quoted || title.is_empty() {
            return None;
        }
        let owner = self.owner;
        if name != "it" {
            self.blocks.push(title);
            return Some((owner, 0));
        }
        let own: Vec<_> = self
            .blocks
            .iter()
            .map(String::as_str)
            .chain([&*title])
            .collect();
        let node = self
            .sheet
            .declare(owner, "function", &title, &own.join("::"), at..at);
        self.sheet.signature(node, &format!("It '{title}'"));
        self.owner = node;
        Some((owner, node))
    }

    /// The arguments of a command up to its end.
    fn tail(&mut self) -> Vec<Arg> {
        let mut args: Vec<Arg> = Vec::new();
        let mut param = None;
        loop {
            self.blank(false);
            let (c, next) = (self.peek(), self.ahead(1));
            match c {
                0 | b'\n' | b';' | b')' | b'}' | b'|' => break,
                b'&' if next == b'&' || !matches!(next, b'0'..=b'9') => break,
                b'&' => self.at += 2,
                b'>' | b'<' => {
                    self.at += 1;
                    while matches!(self.peek(), b'>' | b'&') {
                        self.at += 1;
                    }
                }
                b'1'..=b'6' | b'*' if next == b'>' => self.at += 1,
                b',' => {
                    self.at += 1;
                    self.blank(true);
                    // The rest of a list has the parameter of its first value.
                    param = args.last().and_then(|a: &Arg| a.param.clone());
                }
                b'-' if next.is_ascii_alphabetic() => {
                    self.at += 1;
                    let from = self.at;
                    while word(self.peek()) || self.peek() == b'-' {
                        self.at += 1;
                    }
                    let name = self.slice(from).to_ascii_lowercase();
                    if self.peek() == b':' {
                        self.at += 1;
                    }
                    let at = self.at;
                    args.push(Arg {
                        param: Some(name.clone()),
                        at,
                        ..Arg::default()
                    });
                    param = Some(name);
                }
                b'-' if next == b'-' && self.ahead(2) == b'%' => {
                    while !self.done() && self.peek() != b'\n' {
                        self.at += 1;
                    }
                }
                _ => {
                    let from = self.at;
                    let arg = self.argument(param.take());
                    if self.at == from {
                        self.at += 1;
                    } else {
                        args.push(arg);
                    }
                }
            }
        }
        args
    }

    /// One word of a command.
    fn argument(&mut self, param: Option<String>) -> Arg {
        let at = self.at;
        let mut val = Val::None;
        let mut parts = 0;
        loop {
            let (c, next) = (self.peek(), self.ahead(1));
            match c {
                0 | b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b')' | b'}' | b',' | b'&' => break,
                b'(' | b'{' if parts > 0 => break,
                b'>' | b'<' => break,
                b'"' | b'\'' | b'(' | b'{' => {
                    val = self.operand();
                }
                b'@' if parts == 0
                    && (matches!(next, b'(' | b'{' | b'"' | b'\'') || word(next)) =>
                {
                    val = self.operand();
                }
                b'$' if next == b'(' || next == b'{' || word(next) || next == b'$' => {
                    val = self.operand();
                }
                b'[' if parts == 0 && next.is_ascii_alphabetic() => {
                    // `New-Object [Foo]` and casts are rare, so this is only a word.
                    let (name, _) = self.type_literal();
                    val = self.members(Val::Type(name));
                }
                b'`' => self.at += 2,
                _ => {
                    self.at += 1;
                    val = Val::None;
                }
            }
            parts += 1;
        }
        self.at = self.at.min(self.src.len());
        let text = self.slice(at);
        if parts > 1 && !text.contains(['"', '\'', '(']) {
            // Several parts, as in `$PSScriptRoot\lib.ps1`.
            val = match text.contains('$') {
                true => path::expand(text, &|name| self.value_of(name)),
                false => path::text(text),
            };
        } else if parts > 1 {
            val = Val::None;
        }
        Arg {
            param,
            text: text.to_owned(),
            val,
            at,
        }
    }

    /// Commands with a meaning of their own.
    fn special(&mut self, name: &str, args: &[Arg]) -> Val {
        let named = |params: &[&str]| {
            let mut found = args.iter().filter(|a| !a.text.is_empty());
            found.find(|a| a.param.as_deref().is_some_and(|p| params.contains(&p)))
        };
        let nth = |n: usize| args.iter().filter(|a| a.param.is_none()).nth(n);
        // A switch such as `-Force` seems to have the next word as its value.
        let loose = || {
            nth(0).or_else(|| {
                let switch = |p: &str| {
                    matches!(
                        p,
                        "force" | "global" | "passthru" | "disablenamechecking" | "verbose"
                    )
                };
                args.iter()
                    .find(|a| !a.text.is_empty() && a.param.as_deref().is_some_and(switch))
            })
        };
        let text = |arg: Option<&Arg>| match arg.map(|a| (&a.val, &a.text)) {
            Some((Val::Text(text), _)) => Some(text.clone()),
            Some((Val::None, text)) if !text.contains(['$', '(', '"', '\'', '{', '@']) => {
                Some(text.clone())
            }
            _ => None,
        };
        let spot = |arg: &Arg| arg.at + usize::from(arg.text.starts_with(['"', '\'']));
        match name {
            "import-module" | "ipmo" => {
                let params = ["name", "fullyqualifiedname"];
                if let Some(arg) = named(&params).or_else(loose) {
                    self.load(arg, "import");
                }
            }
            "set-alias" | "new-alias" | "sal" | "nal" => {
                let from = named(&["name"]).or_else(|| nth(0));
                let to = named(&["value"]).or_else(|| nth(usize::from(named(&["name"]).is_none())));
                if let (Some(from), Some(to), Some(arg)) = (text(from), text(to), to) {
                    self.command_use("references", &to, spot(arg));
                    self.aliases.push(json!([from.to_ascii_lowercase(), to]));
                }
            }
            "new-object" => {
                let arg = named(&["typename"]).or_else(|| nth(0));
                if let (Some(t), Some(arg)) = (text(arg), arg) {
                    let facts = json!({"want": "type"});
                    self.sheet
                        .add_use(self.owner, "instantiates", &t, facts, spot(arg));
                    return Val::Object(t, Vec::new());
                }
            }
            "join-path" => {
                let first = named(&["path"]).or_else(|| nth(0));
                let next = usize::from(named(&["path"]).is_none());
                let child = named(&["childpath"]).or_else(|| nth(next));
                let more = named(&["additionalchildpath"]).or_else(|| nth(next + 1));
                if let (Some(first), Some(child)) = (first, child) {
                    let joined = path::join(&first.val, text(Some(child)));
                    return match more {
                        Some(more) => path::join(&joined, text(Some(more))),
                        None => joined,
                    };
                }
            }
            "split-path" => {
                let has = |p: &str| args.iter().any(|a| a.param.as_deref() == Some(p));
                let arg = named(&["path", "parent", "literalpath"]).or_else(|| nth(0));
                if let Some(arg) = arg {
                    return match has("leaf") || has("qualifier") || has("leafbase") {
                        true => path::leaf(&arg.val, has("leaf")),
                        false => path::parent(&arg.val),
                    };
                }
            }
            "resolve-path" | "convert-path" | "get-item" => {
                if let Some(arg) = named(&["path", "literalpath"]).or_else(|| nth(0)) {
                    return arg.val.clone();
                }
            }
            "should" => {
                let invokes = args.iter().any(|a| {
                    matches!(a.param.as_deref(), Some("invoke" | "havebeencalled"))
                        || a.text == "Invoke"
                });
                let arg = named(&["invoke", "commandname"]);
                if let (true, Some(name), Some(arg)) = (invokes, text(arg), arg) {
                    self.command_use("references", &name, spot(arg));
                }
            }
            _ => {
                let naming = NAMING.iter().find(|(command, _)| *command == name);
                if let Some((_, param)) = naming {
                    let all = args.iter().filter(|a| !a.text.is_empty());
                    let of = |a: &&Arg| a.param.as_deref() == Some(param);
                    let mut found: Vec<_> = all.filter(of).collect();
                    if found.is_empty() {
                        found.extend(nth(0));
                    }
                    for arg in found {
                        if let Some(name) = text(Some(arg)) {
                            self.command_use("references", &name, spot(arg));
                        }
                    }
                }
            }
        }
        Val::None
    }
}

/// The name of a text that is only a variable.
fn variable(text: &str) -> Option<String> {
    let name = text.strip_prefix('$')?.trim_matches(['{', '}']);
    let plain = name.bytes().all(|c| word(c) || c == b':');
    (plain && !name.is_empty()).then(|| name.to_ascii_lowercase())
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let mut reader = Reader {
        sheet: Sheet::new(path, source, "powershell")?,
        text: source,
        src: source.as_bytes(),
        at: if source.starts_with('\u{feff}') { 3 } else { 0 },
        owner: 0,
        class: 0,
        inside: 0,
        depth: 0,
        scopes: vec![FastMap::default()],
        floor: 0,
        functions: Vec::new(),
        classes: Vec::new(),
        aliases: Vec::new(),
        loads: Vec::new(),
        blocks: Vec::new(),
        areas: Vec::new(),
        open: Vec::new(),
        lift: false,
    };
    if path.to_ascii_lowercase().ends_with(".psd1") {
        reader.manifest();
    } else {
        while !reader.done() {
            // No bracket is open, so none can end this.
            reader.statements(0);
        }
    }
    let mut near = FastSet::default();
    for row in &mut reader.functions {
        if row[2] == true || row[3] == true {
            near.extend(row[0].as_str().map(str::to_owned));
        }
        if let Some(area) = row[5].as_u64() {
            let (from, to) = reader.areas[area as usize];
            let line = |at: usize| reader.sheet.place(at.min(source.len())).0;
            row[5] = json!([line(from), line(to)]);
        }
    }
    if !near.is_empty() {
        reader
            .sheet
            .split(|name| near.contains(&name.to_ascii_lowercase()));
    }
    let mut facts = Map::new();
    let lists = [
        ("functions", reader.functions),
        ("classes", reader.classes),
        ("aliases", reader.aliases),
        ("loads", reader.loads),
    ];
    for (name, list) in lists {
        if !list.is_empty() {
            facts.insert(name.into(), list.into());
        }
    }
    Ok(reader.sheet.finish(hints, facts))
}
