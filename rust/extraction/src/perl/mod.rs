// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Packages, subs, constants, package variables and attributes of Perl, and what they use.
//!
//! `file["perl"]` keeps for the resolver what the packages declare, import and extend. The
//! class of a value is written as where it starts, `$` for the invocant, `&name` for the
//! result of a sub, `?n` for a variable of which only the called methods are known, or the
//! name of a class, and the methods that are called on it. A `+`
//! after a method says that it gets arguments. Code in strings, `AUTOLOAD`, symbolic
//! references and names in variables are not followed.

mod lex;

use crate::files::{FastMap, FastSet};
use crate::sheet::Sheet;
use crate::value::{json, Map, Value};
use lex::{words, Brace, Kind, Token};

/// Words of the language, and functions of it that take no name of the project.
const BUILTIN: &str = " abs accept and alarm atan2 bind binmode bless break caller chdir chmod \
    chomp chop chown chr chroot close closedir cmp connect continue cos crypt dbmclose dbmopen \
    default defined delete die do dump each else elsif endgrent endhostent endnetent endprotoent \
    endpwent endservent eof eq eval evalbytes exec exists exit exp fc fcntl fileno flock for \
    foreach fork format formline ge getc getgrent getgrgid getgrnam gethostbyaddr gethostbyname \
    gethostent getlogin getnetbyaddr getnetbyname getnetent getpeername getpgrp getppid \
    getpriority getprotobyname getprotobynumber getprotoent getpwent getpwnam getpwuid \
    getservbyname getservbyport getservent getsockname getsockopt given glob gmtime goto grep gt \
    hex if index int ioctl isa join keys kill last lc lcfirst le length link listen local \
    localtime log lstat lt map mkdir msgctl msgget msgrcv msgsnd my ne next no not oct open \
    opendir or ord our pack package pipe pop pos print printf prototype push qw quotemeta rand \
    read readdir readline readlink readpipe recv redo ref rename require reset return reverse \
    rewinddir rindex rmdir say scalar seek seekdir select semctl semget semop send setgrent \
    sethostent setnetent setpgrp setpriority setprotoent setpwent setservent setsockopt shift \
    shmctl shmget shmread shmwrite shutdown sin sleep socket socketpair sort splice split sprintf \
    sqrt srand stat state study sub substr symlink syscall sysopen sysread sysseek system \
    syswrite tell telldir tie tied time times truncate uc ucfirst umask undef unless unlink \
    unpack unshift untie until use utime values vec wait waitpid wantarray warn when while write \
    x xor __FILE__ __LINE__ __PACKAGE__ __SUB__ __CLASS__ STDIN STDOUT STDERR ARGV ENV INC BEGIN \
    END INIT CHECK UNITCHECK ADJUST try catch finally defer ";

fn builtin(name: &str) -> bool {
    BUILTIN.split_ascii_whitespace().any(|b| b == name)
}

/// Names of the variable that holds the invocant.
const SELF: &[&str] = &["$self", "$class", "$this", "$proto", "$me", "$invocant"];

/// Where a value starts, and the methods called on it.
#[derive(Clone, Debug, PartialEq)]
struct Class {
    base: String,
    steps: Vec<String>,
}

impl Class {
    fn new(base: &str) -> Self {
        Self {
            base: base.into(),
            steps: Vec::new(),
        }
    }

    fn step(&self, name: &str, given: bool) -> Self {
        let mut next = self.clone();
        let mark = if given { "+" } else { "" };
        next.steps.push(format!("{name}{mark}"));
        next
    }

    /// Whether only the methods that are called on it are known.
    fn open(&self) -> Option<usize> {
        self.base.strip_prefix('?')?.parse().ok()
    }

    fn value(&self) -> Value {
        let steps = self.steps.iter().map(|s| Value::from(s.as_str()));
        json!([self.base.as_str(), steps.collect::<Vec<_>>()])
    }
}

/// The objects that a sub returns, as far as they are known.
type Returns = Vec<Class>;

/// More ways out of a sub than this are not kept.
const WAYS: usize = 6;

fn add_return(returns: &mut Returns, class: Option<Class>) {
    let class = class.filter(|c| c.open().is_none() && !returns.contains(c));
    returns.extend(class.filter(|_| returns.len() < WAYS));
}

#[derive(Default)]
struct Package {
    name: String,
    node: Option<usize>,
    class: bool,
    isa: Vec<String>,
    roles: Vec<String>,
    imports: Vec<Value>,
    default: Vec<String>,
    allowed: Vec<String>,
    tags: FastMap<String, Vec<String>>,
    aliases: Vec<Value>,
    fluent: bool,
}

impl Package {
    /// Put the names of a list in the place of the list in another one.
    fn expand(&mut self) {
        for _ in 0..4 {
            let (default, allowed) = (self.default.clone(), self.allowed.clone());
            let tags = self.tags.clone();
            let own = |list: &mut Vec<String>| {
                let mut names: Vec<String> = Vec::new();
                for name in list.drain(..) {
                    let more = match name.as_str() {
                        "@EXPORT" => default.clone(),
                        "@EXPORT_OK" => allowed.clone(),
                        "%" => tags.values().flatten().cloned().collect(),
                        _ => match name.strip_prefix(':') {
                            Some(tag) => tags.get(tag).cloned().unwrap_or_default(),
                            None => vec![name],
                        },
                    };
                    for name in more {
                        if !names.contains(&name) {
                            names.push(name);
                        }
                    }
                }
                *list = names;
            };
            own(&mut self.default);
            own(&mut self.allowed);
            self.tags.values_mut().for_each(own);
        }
    }
}

/// A sub whose rows are written at the end.
struct Sub {
    package: usize,
    name: String,
    node: usize,
    returns: Returns,
    /// Whether it is an attribute, and one that returns the object when it is set.
    attribute: bool,
    fluent: bool,
}

/// A value that a statement keeps.
enum Goal {
    /// A variable, and whether another value was possible.
    Variable(String, bool),
    Return,
}

/// Braces around a place.
struct Frame {
    /// The token that closes it.
    close: usize,
    /// The package and the declaration to go back to.
    package: usize,
    owner: usize,
    /// The sub that it is the body of.
    sub: Option<usize>,
    /// Whether it is the body of a sub without a name.
    anonymous: bool,
    /// Whether the first argument is the invocant.
    method: bool,
    variables: FastMap<String, Option<Class>>,
    /// The first `shift` of a body, which takes the invocant.
    shifted: Option<usize>,
    returns: Returns,
    /// Where the current statement starts, and what takes its value.
    start: usize,
    goal: Option<(Goal, usize)>,
    /// A package that was opened in it and ends with it.
    opened: Option<usize>,
    /// What the last statement gives.
    tail: Option<Class>,
}

struct Reader<'t, 'a> {
    tokens: &'t [Token<'a>],
    sheet: Sheet<'a>,
    packages: Vec<Package>,
    subs: Vec<Sub>,
    frames: Vec<Frame>,
    package: usize,
    owner: usize,
    loads: Vec<Value>,
    libraries: Vec<Value>,
    /// The class of the value that ends at a token, and where its expression starts.
    ends: FastMap<usize, (usize, Class)>,
    /// What the last sub without a name returns.
    last: Returns,
    /// The methods called on each variable of an unknown class.
    called: Vec<Vec<String>>,
    /// The methods called on a class by its name, or on what it gives.
    named: FastSet<(String, String)>,
    /// The attributes that the current statement declares.
    attributes: Vec<usize>,
    /// Bodies of subs, by the token of their opening brace.
    bodies: FastMap<usize, (Option<usize>, bool, Vec<String>)>,
    end: usize,
}

/// A name without the trailing `::`.
fn tidy(name: &str) -> &str {
    let name = name.strip_suffix("::").unwrap_or(name);
    name.strip_prefix("::").unwrap_or(name)
}

fn plain(name: &str) -> bool {
    let first = |c: char| c.is_alphabetic() || c == '_';
    name.starts_with(first) && name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Whether a text is the name of a package.
fn module(name: &str) -> bool {
    let part = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_');
    let mut parts = name.split("::");
    parts.next().is_some_and(plain) && parts.all(part)
}

impl<'t, 'a> Reader<'t, 'a> {
    fn get(&self, at: usize) -> Option<&'t Token<'a>> {
        self.tokens.get(at)
    }

    fn op(&self, at: usize, op: &str) -> bool {
        self.get(at).is_some_and(|t| t.is(op))
    }

    fn back(&self, at: usize, by: usize) -> Option<&'t Token<'a>> {
        self.tokens.get(at.checked_sub(by)?)
    }

    fn frame(&mut self) -> &mut Frame {
        // The frame of the file is never closed.
        self.frames.last_mut().unwrap()
    }

    /// The package that names are looked up in.
    fn own(&mut self) -> &mut Package {
        &mut self.packages[self.package]
    }

    /// The strings from a token to the end of the statement or of its brackets.
    fn strings(&self, mut at: usize) -> Vec<(&'a str, usize)> {
        let mut found = Vec::new();
        while let Some(token) = self.get(at) {
            match token.kind {
                Kind::Text { plain: true } => found.push((token.text, token.at)),
                Kind::Words => found.extend(words(token)),
                Kind::Op if matches!(token.text, ";" | ")" | "]" | "}") => break,
                Kind::Op if token.text == "{" => at = token.pair.min(self.tokens.len()),
                Kind::Word if matches!(token.text, "if" | "unless" | "or") => break,
                _ => {}
            }
            if let Some(next) = self.get(at + 1).filter(|t| t.is("(") || t.is("[")) {
                let within = self.strings(at + 2);
                found.extend(within);
                at = next.pair.min(self.tokens.len());
            } else {
                at += 1;
            }
        }
        found
    }

    fn qualified(&self, name: &str) -> String {
        let package = &self.packages[self.package].name;
        match package.as_str() {
            _ if name.contains("::") => name.to_owned(),
            "main" => name.to_owned(),
            package => format!("{package}::{name}"),
        }
    }

    /// Where the statement around a token ends.
    fn statement_end(&self, mut at: usize) -> usize {
        while let Some(token) = self.get(at) {
            match token.text {
                ";" if token.kind == Kind::Op => return token.at + 1,
                "}" | ")" | "]" if token.kind == Kind::Op => return token.at,
                "(" | "[" | "{" if token.kind == Kind::Op && token.pair != usize::MAX => {
                    at = token.pair;
                }
                _ => {}
            }
            at += 1;
        }
        self.end
    }

    fn declare_sub(&mut self, kind: &str, name: &str, from: usize, to: usize) -> usize {
        let qualified = self.qualified(name);
        let parent = self.packages[self.package].node.unwrap_or(0);
        let short = name.rsplit("::").next().unwrap_or(name);
        self.sheet
            .declare(parent, kind, short, &qualified, from..to)
    }

    fn add_sub(&mut self, name: &str, node: usize, attribute: bool) -> usize {
        let (package, name) = match name.rsplit_once("::") {
            Some((package, name)) => (self.package_named(tidy(package)), name),
            None => (self.package, name),
        };
        self.subs.push(Sub {
            package,
            name: name.into(),
            node,
            returns: Returns::new(),
            attribute,
            fluent: attribute && self.packages[self.package].fluent,
        });
        self.subs.len() - 1
    }

    fn package_named(&mut self, name: &str) -> usize {
        let known = self.packages.iter().position(|p| p.name == name);
        known.unwrap_or_else(|| {
            self.packages.push(Package {
                name: name.into(),
                ..Package::default()
            });
            self.packages.len() - 1
        })
    }

    /// The comment or POD just before a declaration.
    fn doc(&mut self, node: usize, at: usize) {
        let before = &self.sheet.source[..at];
        let before = &before[..before.rfind('\n').map_or(0, |n| n + 1)];
        let mut lines = before.lines().rev().peekable();
        let mut found = Vec::new();
        while let Some(line) = lines.next_if(|l| l.trim_start().starts_with('#')) {
            let line = line.trim_start().trim_start_matches('#');
            if !line.starts_with('!') && line.chars().any(char::is_alphanumeric) {
                found.push(line.strip_prefix(' ').unwrap_or(line));
            }
            if found.len() > 40 {
                break;
            }
        }
        if found.is_empty() {
            while lines.next_if(|l| l.trim().is_empty()).is_some() {}
            if lines.next_if(|l| l.starts_with("=cut")).is_some() {
                for line in lines.take(60) {
                    if line.starts_with("=head") || line.starts_with("=item") {
                        break;
                    }
                    if line.starts_with('=') {
                        found.clear();
                        continue;
                    }
                    found.push(line);
                }
            }
        }
        found.reverse();
        self.sheet.doc(node, &found.join("\n"));
    }

    fn facts(&self, want: &str) -> Value {
        json!({"want": want, "package": self.package})
    }

    /// A use of a sub or constant by its name.
    fn call(&mut self, name: &str, at: usize, kind: &str, sure: bool) {
        let name = name.strip_prefix("CORE::GLOBAL::").unwrap_or(name);
        if name.starts_with("CORE::") || name.ends_with("::") {
            return;
        }
        let mut facts = self.facts("sub");
        // Without brackets or `&` the word can also be a string or a handle.
        if !sure {
            facts["bare"] = true.into();
        }
        self.sheet.add_use(self.owner, kind, name, facts, at);
    }

    fn class_use(&mut self, name: &str, at: usize, kind: &str) {
        let name = tidy(name);
        if module(name) {
            let facts = self.facts("class");
            self.sheet.add_use(self.owner, kind, name, facts, at);
        }
    }

    fn method(&mut self, name: &str, at: usize, class: Option<&Class>) {
        if let Some(open) = class.filter(|c| c.steps.is_empty()).and_then(Class::open) {
            let known = &mut self.called[open];
            if !known.iter().any(|n| n == name) {
                known.push(name.into());
            }
        }
        let mut facts = self.facts("method");
        if let Some(class) = class {
            if module(&class.base) {
                self.named.insert((class.base.clone(), name.into()));
            }
            facts["class"] = class.value();
        }
        self.sheet.add_use(self.owner, "calls", name, facts, at);
    }

    /// The class of a variable at this place.
    fn variable(&self, name: &str) -> Option<Class> {
        for frame in self.frames.iter().rev() {
            if let Some(known) = frame.variables.get(name) {
                return known.clone();
            }
        }
        None
    }

    fn unknown(&mut self) -> Class {
        self.called.push(Vec::new());
        Class::new(&format!("?{}", self.called.len() - 1))
    }

    fn set(&mut self, name: &str, class: Option<Class>, fresh: bool) {
        let other = self.unknown();
        let class = Some(class.unwrap_or_else(|| other.clone()));
        if fresh {
            let frame = self.frame();
            frame.variables.insert(name.into(), class);
            return;
        }
        let depth = self.frames.len();
        for (i, frame) in self.frames.iter_mut().enumerate().rev() {
            if let Some(known) = frame.variables.get_mut(name) {
                // One way through the code gives it, and another does not.
                let open = known.as_ref().is_none_or(|k| k.open().is_some());
                let certain = i + 1 == depth || open || *known == class;
                *known = if certain { class } else { Some(other) };
                return;
            }
        }
    }

    /// Whether the innermost sub gets the invocant as its first argument.
    fn in_method(&self) -> bool {
        let body = |f: &&Frame| f.sub.is_some() || f.anonymous;
        self.frames
            .iter()
            .rev()
            .find(body)
            .is_some_and(|f| f.method)
    }

    /// Whether a `shift` takes the invocant.
    fn takes_invocant(&self, at: usize) -> bool {
        let body = |f: &&Frame| f.sub.is_some() || f.anonymous;
        let body = self.frames.iter().rev().find(body);
        body.is_some_and(|f| f.method && f.shifted.is_none_or(|first| first == at))
    }

    /// Find the class of the value that ends at a token, and where it starts.
    fn value_at(&self, at: usize) -> Option<(usize, Class)> {
        if let Some(known) = self.ends.get(&at) {
            return Some(known.clone());
        }
        let token = self.get(at)?;
        let member = self.back(at, 1).is_some_and(|t| t.is("->"));
        let class = match token.kind {
            _ if member => return None,
            Kind::Var if token.text.starts_with('$') => self.variable(token.text)?,
            Kind::Word if token.text == "shift" && self.takes_invocant(at) => Class::new("$"),
            Kind::Word if token.text == "__PACKAGE__" || token.text == "__CLASS__" => {
                Class::new(&self.packages[self.package].name)
            }
            Kind::Word if module(tidy(token.text)) && !builtin(token.text) => {
                Class::new(tidy(token.text))
            }
            Kind::Text { plain: true } if module(token.text) => Class::new(token.text),
            // `$_[0]`
            Kind::Op if token.text == "]" => {
                let own = self.back(at, 3).is_some_and(|t| t.text == "$_")
                    && self.op(at - 2, "[")
                    && self.back(at, 1).is_some_and(|t| t.text == "0")
                    && self.takes_invocant(usize::MAX);
                return own.then(|| (at - 3, Class::new("$")));
            }
            // `(shift)` and `($self)`
            Kind::Op if token.text == ")" && token.pair != usize::MAX => {
                let open = token.pair;
                let (start, class) = self.value_at(at.checked_sub(1)?)?;
                let called = (open.checked_sub(1).and_then(|b| self.get(b))).is_some_and(|t| {
                    t.kind == Kind::Word && !builtin(t.text) || t.kind == Kind::Var
                });
                let shifted = at == open + 1 && self.back(open, 1).is_some_and(|t| t.word("shift"));
                if shifted && self.takes_invocant(open - 1) {
                    return Some((open - 1, Class::new("$")));
                }
                if start != open + 1 || called {
                    return None;
                }
                return Some((open, class));
            }
            _ => return None,
        };
        Some((at, class))
    }

    /// Whether a value from `from` on is all that a statement gives. `$self->{x} ||= Class->new`
    /// gives what it keeps.
    fn whole(&self, start: usize, from: usize) -> bool {
        let kept = |t: &Token| matches!(t.text, "=" | "||=" | "//=");
        from == start || from > start && self.back(from, 1).is_some_and(kept)
    }

    /// The end of a statement or of a part of it. Keep the value that ends just before.
    fn settle(&mut self, at: usize) {
        let Some((goal, start)) = self.frame().goal.take() else {
            return;
        };
        let found = (at > start).then(|| self.value_at(at - 1)).flatten();
        let mut class = found
            .filter(|(from, _)| self.whole(start, *from))
            .map(|(_, c)| c);
        if class.is_none() && self.get(start).is_some_and(|t| t.word("bless")) {
            class = self.blessed(start, at);
        }
        match goal {
            Goal::Variable(name, fresh) => {
                // A method that takes `$class` and makes `$self` makes an object of the class,
                // unless another class is written there.
                let given = ["$class", "$proto"].iter().any(|c| {
                    let known = self.variable(c);
                    known.is_some_and(|k| k.base == "$" && k.steps.is_empty())
                });
                let written = |c: &Class| !c.base.starts_with(['$', '?', '&']);
                let class = match class {
                    Some(class) if written(&class) => Some(class),
                    _ if fresh && name == "$self" && given && self.in_method() => {
                        Some(Class::new("$"))
                    }
                    class => class,
                };
                self.set(&name, class, fresh);
            }
            Goal::Return => {
                let nothing = at == start
                    || at == start + 1 && self.get(start).is_some_and(|t| t.word("undef"));
                if !nothing {
                    self.returned(class);
                }
            }
        }
    }

    /// What a statement gives, if it is the last one of a sub.
    fn statement(&self, start: usize, end: usize) -> Option<Class> {
        if start >= end || self.tokens[start].word("return") {
            return None;
        }
        if self.tokens[start].word("bless") {
            return self.blessed(start, end);
        }
        let (from, class) = self.value_at(end - 1)?;
        self.whole(start, from).then_some(class)
    }

    fn returned(&mut self, class: Option<Class>) {
        let body = |f: &&mut Frame| f.sub.is_some() || f.anonymous;
        if let Some(frame) = self.frames.iter_mut().rev().find(body) {
            add_return(&mut frame.returns, class);
        }
    }

    /// The class that `bless` gives from `start` up to `end`.
    fn blessed(&self, start: usize, end: usize) -> Option<Class> {
        let mut last = end.checked_sub(1)?;
        let bracket = self.op(start + 1, "(");
        if bracket {
            if self.get(start + 1)?.pair != last {
                return None;
            }
            last -= 1;
        }
        // The class follows the last comma outside of brackets.
        let (mut at, mut comma) = (start + 1 + usize::from(bracket), None);
        while at <= last {
            let token = self.get(at)?;
            if token.kind == Kind::Op {
                match token.text {
                    "(" | "[" | "{" => at = token.pair,
                    "," | "=>" => comma = Some(at),
                    _ => {}
                }
            }
            at += 1;
        }
        let Some(comma) = comma else {
            return Some(Class::new(&self.packages[self.package].name));
        };
        if self.get(comma + 1)?.word("ref") {
            // `ref($class) || $class`
            return self.value_at(last).map(|(_, c)| c);
        }
        let (from, class) = self.value_at(last)?;
        (from == comma + 1 || self.op(from - 1, "||")).then_some(class)
    }

    /// Whether a statement starts at this token.
    fn starts(&self, at: usize) -> bool {
        self.frames.last().is_some_and(|f| f.start == at)
    }

    fn open_block(&mut self, at: usize) {
        let token = &self.tokens[at];
        let (sub, anonymous, method, variables) = match self.bodies.remove(&at) {
            Some((sub, method, own)) => {
                let own = own.into_iter().map(|name| (name, Some(self.unknown())));
                (sub, sub.is_none(), method, own.collect())
            }
            None => (None, false, false, FastMap::default()),
        };
        let mut frame = Frame {
            close: token.pair,
            package: self.package,
            owner: self.owner,
            sub,
            anonymous,
            method,
            variables,
            shifted: None,
            returns: Returns::new(),
            start: at + 1,
            goal: None,
            opened: None,
            tail: None,
        };
        if method {
            for name in SELF {
                if let Some(class) = frame.variables.get_mut(*name) {
                    *class = Some(Class::new("$"));
                }
            }
        }
        if let Some(sub) = sub {
            self.owner = self.subs[sub].node;
        }
        self.frames.push(frame);
    }

    fn close_block(&mut self, at: usize) {
        self.settle(at);
        // The value of the last statement is what a sub returns.
        let frame = self.frames.last().unwrap();
        let start = frame.start;
        let body = frame.sub.is_some() || frame.anonymous;
        if body {
            let value = match start < at {
                true => self.statement(start, at),
                false => self.frame().tail.take(),
            };
            add_return(&mut self.frame().returns, value);
        }
        if self.frames.len() > 1 {
            let frame = self.frames.pop().unwrap();
            let end = self.tokens[at].at + 1;
            self.finish_package(frame.opened, end);
            if let Some(sub) = frame.sub {
                self.sheet.end(self.subs[sub].node, end);
                self.subs[sub].returns = frame.returns;
            } else if frame.anonymous {
                self.last = frame.returns;
            }
            self.package = frame.package;
            self.owner = frame.owner;
        }
        if self.tokens[at].brace == Brace::Block {
            // `sub { ... }` and `do { ... }` can stand in a statement. A block ends one.
            let open = self.tokens[at].pair;
            let inside = (open.checked_sub(1).and_then(|b| self.get(b))).is_some_and(|t| {
                t.kind == Kind::Word
                    && matches!(
                        t.text,
                        "sub" | "do" | "eval" | "map" | "grep" | "sort" | "try"
                    )
            });
            let ends = !inside && !self.anonymous_before(open);
            if ends {
                self.frame().start = at + 1;
                self.frame().tail = None;
                self.frame().goal = None;
                self.attributes.clear();
            }
        }
    }

    /// Whether the brace is the body of a sub without a name, behind a signature.
    fn anonymous_before(&self, open: usize) -> bool {
        let Some(close) = self.back(open, 1).filter(|t| t.is(")")) else {
            return false;
        };
        let before = |by| close.pair.checked_sub(by).and_then(|b| self.get(b));
        before(1).is_some_and(|t| matches!(t.text, "sub" | "method"))
    }

    fn finish_package(&mut self, node: Option<usize>, end: usize) {
        if let Some(node) = node {
            self.sheet.end(node, end);
        }
    }

    /// `package NAME;`, `package NAME { ... }` and `class NAME`.
    fn open_package(&mut self, at: usize, class: bool) -> Option<usize> {
        let name = self.get(at + 1).filter(|t| t.kind == Kind::Word)?;
        let own = tidy(name.text);
        if !module(own) {
            return None;
        }
        let mut next = at + 2;
        let mut parents = Vec::new();
        while let Some(token) = self.get(next) {
            if token.is(";") || token.is("{") {
                break;
            }
            // `:isa(Parent 1.0)` and `isa Parent`
            if token.word("isa") {
                let from = next + 1 + usize::from(self.op(next + 1, "("));
                let parent = self.get(from).filter(|t| t.kind == Kind::Word);
                parents.extend(parent.map(|t| (tidy(t.text), t.at)));
            }
            if !matches!(token.kind, Kind::Number | Kind::Word | Kind::Op) {
                return None;
            }
            next += 1;
        }
        let token = self.get(next)?;
        let block = token.is("{");
        if !block {
            // It ends where the next one starts.
            let before = self.frame().opened.take();
            self.finish_package(before, self.tokens[at].at);
        } else {
            self.open_block(next);
        }
        let index = self.package_named(own);
        self.package = index;
        self.packages[index].class |= class;
        let source = self.sheet.source;
        let last = match block {
            true if token.pair != usize::MAX => self.tokens[token.pair].at + 1,
            _ => self.end,
        };
        if own == "main" {
            self.owner = 0;
        } else {
            let from = self.tokens[at].at;
            let node = self.sheet.declare(0, "module", own, own, from..last);
            self.sheet.signature(node, &source[from..token.at]);
            self.doc(node, from);
            self.packages[index].node.get_or_insert(node);
            self.owner = node;
            self.frame().opened = Some(node);
        }
        for (parent, at) in parents {
            self.own().isa.push(parent.into());
            self.class_use(parent, at, "extends");
        }
        self.frame().start = next + 1;
        Some(next + 1)
    }

    /// `sub NAME ... { ... }` and `sub { ... }`. Gives the token to go on at.
    fn open_sub(&mut self, at: usize) -> Option<usize> {
        let source = self.sheet.source;
        let name = self.get(at + 1).filter(|t| t.kind == Kind::Word);
        let mut next = at + 1 + usize::from(name.is_some());
        let word = self.tokens[at].text;
        let mut parameters = Vec::new();
        while let Some(token) = self.get(next) {
            if token.is("{") || token.is(";") {
                break;
            }
            if token.is("(") {
                if token.pair == usize::MAX {
                    return None;
                }
                let inner = &self.tokens[next..token.pair];
                let own = inner
                    .iter()
                    .filter(|t| t.kind == Kind::Var && t.text.len() > 1);
                parameters.extend(own.map(|t| t.text.to_owned()));
                next = token.pair;
            } else if token.is("}") || token.is("=") {
                return None;
            }
            next += 1;
        }
        let body = self.get(next).filter(|t| t.is("{"))?;
        let signed = parameters
            .first()
            .is_some_and(|p| SELF.contains(&p.as_str()));
        let method = word == "method" || signed || self.takes_self(next);
        if word == "method" {
            parameters.push("$self".into());
            parameters.push("$class".into());
        }
        let Some(name) = name else {
            // One of a declaration of the class gets the object. Others may not.
            let word = (self.frames.last())
                .and_then(|f| self.get(f.start))
                .filter(|t| t.kind == Kind::Word && t.at < self.tokens[at].at);
            let own = word.is_some_and(|t| {
                matches!(
                    t.text,
                    "has" | "around" | "before" | "after" | "override" | "augment"
                )
            });
            self.bodies.insert(next, (None, own && method, parameters));
            return Some(at + 1);
        };
        if builtin(name.text)
            && matches!(name.text, "BEGIN" | "END" | "INIT" | "CHECK" | "UNITCHECK")
        {
            self.bodies.insert(next, (None, false, Vec::new()));
            return Some(next);
        }
        let from = self.tokens[at].at;
        let end = self.get(body.pair).map_or(self.end, |t| t.at + 1);
        let kind = if method { "method" } else { "function" };
        let node = self.declare_sub(kind, tidy(name.text), from, end);
        self.sheet.signature(node, &source[from..body.at]);
        self.doc(node, from);
        let sub = self.add_sub(tidy(name.text), node, false);
        self.bodies.insert(next, (Some(sub), method, parameters));
        Some(next)
    }

    /// Whether a body starts with taking the invocant from its arguments.
    fn takes_self(&self, body: usize) -> bool {
        let known = |t: &Token| SELF.contains(&t.text);
        for at in body + 1..body + 9 {
            let Some(token) = self.get(at) else {
                return false;
            };
            if known(token) {
                let my = self.back(at, 1).is_some_and(|t| t.word("my"));
                let list = self.op(at - 1, "(") && self.back(at, 2).is_some_and(|t| t.word("my"));
                let shifted =
                    self.op(at + 1, "=") && self.get(at + 2).is_some_and(|t| t.word("shift"));
                let first = self.op(at + 1, "=")
                    && self.get(at + 2).is_some_and(|t| t.text == "$_")
                    && self.op(at + 3, "[");
                return my && (shifted || first) || list;
            }
            let after = at + 4 + usize::from(self.op(at + 4, "}"));
            if token.text == "$_" && self.op(at + 1, "[") && self.op(after, "->") {
                return self.get(at + 2).is_some_and(|t| t.text == "0")
                    && self
                        .get(after + 1)
                        .is_some_and(|t| t.kind == Kind::Word || t.is("{"));
            }
            if token.word("shift") {
                let arrow = at + 1 + 2 * usize::from(self.op(at + 1, "("));
                return self.op(arrow, "->")
                    && self
                        .get(arrow + 1)
                        .is_some_and(|t| t.kind == Kind::Word || t.is("{"));
            }
        }
        false
    }

    /// `use` and `no`. Gives the token to go on at.
    fn uses(&mut self, at: usize) -> Option<usize> {
        let name = self.get(at + 1).filter(|t| t.kind == Kind::Word)?;
        let module = tidy(name.text);
        if self.tokens[at].text == "no" {
            return None;
        }
        let mut next = at + 2;
        if self.get(next).is_some_and(|t| t.kind == Kind::Number) {
            next += 1;
        }
        let strings = self.strings(next);
        let strings = match self.op(next, "(") {
            true => self.strings(next + 1),
            false => strings,
        };
        match module {
            "strict" | "warnings" | "utf8" | "feature" | "experimental" | "integer" | "vars"
            | "overload" | "version" | "bytes" | "open" | "locale" | "bigint" | "mro" | "if" => {
                return None
            }
            "lib" => {
                // `use lib "$Bin/lib"` is under the folder of the script.
                let list: Vec<_> = (at..self.tokens.len())
                    .map(|i| &self.tokens[i])
                    .take_while(|t| !t.is(";"))
                    .collect();
                for token in list {
                    let here = token.text.contains("$Bin") || token.text.contains("$FindBin::Bin");
                    let words: Vec<_> = match token.kind {
                        Kind::Words => words(token).map(|w| w.0).collect(),
                        Kind::Text { plain } if plain || here => vec![token.text],
                        _ => continue,
                    };
                    for path in words {
                        let path = path.rsplit_once("Bin").map_or(path, |(_, rest)| {
                            rest.trim_start_matches('}').trim_start_matches('/')
                        });
                        self.libraries.push(json!([path, here]));
                    }
                }
                return None;
            }
            "constant" => {
                self.constants(next);
                return Some(next);
            }
            "fields" => {
                let end = self.statement_end(at);
                for (name, from) in strings {
                    self.attribute(name, from, end.min(from + name.len()));
                }
                return None;
            }
            "parent" | "base" => {
                for (name, from) in strings {
                    if !name.starts_with('-') {
                        self.inherit(name, from);
                    }
                }
                return None;
            }
            _ => {}
        }
        if module == "Sub::Exporter" {
            // `use Sub::Exporter -setup => { exports => [...], groups => ... }`
            self.exporter(at, self.statement_end(at));
        }
        let facts = json!({"want": "module"});
        let short = module.to_owned();
        self.sheet
            .add_use(self.owner, "imports", &short, facts, name.at);
        self.loads.push(short.as_str().into());
        if matches!(
            module,
            "Moo" | "Moose" | "Mouse" | "Object::Pad" | "Class::Accessor"
        ) {
            self.own().class = true;
        }
        if module == "Mojo::Base" {
            self.own().fluent = true;
            for (name, from) in &strings {
                if !name.starts_with('-') {
                    self.inherit(name, *from);
                }
            }
            let base = |i: &usize| {
                self.get(*i).is_some_and(|t| t.text == "-base")
                    || self.op(*i, "-") && self.get(i + 1).is_some_and(|t| t.word("base"))
            };
            let mut arguments = (next..self.tokens.len()).take_while(|i| !self.op(*i, ";"));
            if arguments.any(|i| base(&i)) {
                self.inherit(module, name.at);
            }
        }
        let empty = self.op(next, "(") && self.op(next + 1, ")");
        let mut names: Vec<_> = strings.iter().map(|s| Value::from(s.0)).collect();
        names.extend(self.groups(next, short.as_str()));
        let row = match names.is_empty() && !empty {
            true => json!([short.as_str(), null]),
            false => json!([short.as_str(), names]),
        };
        self.own().imports.push(row);
        for (name, from) in strings {
            let name = name.strip_prefix('&').unwrap_or(name);
            if plain(name) {
                let facts = json!({"want": "import", "module": short.as_str()});
                self.sheet.add_use(self.owner, "imports", name, facts, from);
            }
        }
        // Functions in the arguments are read as in other code.
        Some(next)
    }

    /// `use_ok('Module')` of Test::More.
    fn tested(&mut self, at: usize) {
        let next = at + 1 + usize::from(self.op(at + 1, "("));
        let text = self
            .get(next)
            .filter(|t| t.kind == Kind::Text { plain: true });
        let Some(token) = text.filter(|t| module(t.text)) else {
            return;
        };
        let facts = json!({"want": "module"});
        self.sheet
            .add_use(self.owner, "imports", token.text, facts, token.at);
        self.loads.push(token.text.into());
        if self.tokens[at].text == "use_ok" {
            let row = json!([token.text, null]);
            self.own().imports.push(row);
        }
    }

    fn inherit(&mut self, name: &str, at: usize) {
        if module(name) {
            self.own().class = true;
            self.own().isa.push(name.into());
            self.loads.push(name.into());
            self.class_use(name, at, "extends");
        }
    }

    fn constants(&mut self, at: usize) {
        let Some(token) = self.get(at) else { return };
        let mut names = Vec::new();
        if token.is("{") {
            let mut next = at + 1;
            while next < token.pair.min(self.tokens.len()) {
                let one = &self.tokens[next];
                if self.op(next + 1, "=>") {
                    // The value goes on to the next comma.
                    let mut end = next + 2;
                    while end < token.pair && !self.op(end, ",") {
                        let open = self.tokens[end].kind == Kind::Op
                            && matches!(self.tokens[end].text, "(" | "[" | "{");
                        end = if open { self.tokens[end].pair } else { end + 1 }.max(end + 1);
                    }
                    let last = self.get(end - 1).map_or(one.at, |t| t.at + t.text.len());
                    names.push((one.text, one.at, last));
                    next = end + 1;
                } else {
                    next += 1;
                }
            }
        } else if matches!(token.kind, Kind::Word | Kind::Text { plain: true }) {
            names.push((token.text, token.at, self.statement_end(at)));
        }
        for (name, from, to) in names {
            if plain(name) {
                let node = self.declare_sub("constant", name, from, to);
                let text = &self.sheet.source[from..to.max(from)];
                self.sheet.signature(node, text.trim_end_matches(';'));
                self.doc(node, from);
                self.add_sub(name, node, false);
            }
        }
    }

    fn attribute(&mut self, name: &str, from: usize, to: usize) {
        let name = name.strip_prefix('+').unwrap_or(name);
        if plain(name) {
            let node = self.declare_sub("property", name, from, to);
            let sub = self.add_sub(name, node, true);
            self.attributes.push(sub);
        }
    }

    /// `has NAME => ...` and `has [NAMES] => ...`.
    fn has(&mut self, at: usize) {
        let next = at + 1 + usize::from(self.op(at + 1, "("));
        let Some(token) = self.get(next) else { return };
        let to = self.statement_end(at + 1);
        let names = match token.kind {
            Kind::Word if self.op(next + 1, "=>") => vec![(token.text, token.at)],
            Kind::Text { plain: true } => vec![(token.text, token.at)],
            Kind::Op if token.text == "[" => self.strings(next + 1),
            _ => return,
        };
        self.own().class = true;
        let from = self.tokens[at].at;
        let single = names.len() == 1;
        for (name, place) in names {
            self.attribute(name, if single { from } else { place }, to);
        }
        self.sheet_attributes(from, to);
        // `isa => InstanceOf['Class']`, `isa => 'Class'` and `builder => 'method'`
        let mut next = next + 1;
        let mut class = None;
        while let Some(token) = self.get(next).filter(|t| t.at < to) {
            let value = self.get(next + 2).filter(|_| self.op(next + 1, "=>"));
            match (token.text, value) {
                ("isa", Some(value)) => {
                    let value = match self.op(next + 3, "[") && value.word("InstanceOf") {
                        true => self.get(next + 4),
                        false => Some(value),
                    };
                    class = value
                        .filter(|t| t.kind == Kind::Text { plain: true } && module(t.text))
                        .map(|t| Class::new(t.text));
                }
                ("builder", Some(value)) if class.is_none() => {
                    let name = match value.kind {
                        Kind::Text { plain: true } => Some(value.text.to_owned()),
                        Kind::Number => (self.attributes.first())
                            .map(|a| format!("_build_{}", self.subs[*a].name)),
                        _ => None,
                    };
                    class = name.map(|n| Class::new("$").step(&n, false));
                }
                _ => {}
            }
            next += 1;
        }
        if let Some(class) = class {
            for sub in &self.attributes {
                self.subs[*sub].returns = vec![class.clone()];
            }
        }
    }

    fn sheet_attributes(&mut self, from: usize, to: usize) {
        let text = &self.sheet.source[from..to.max(from)];
        let line = text.lines().next().unwrap_or_default();
        for sub in self.attributes.clone() {
            let node = self.subs[sub].node;
            self.sheet.signature(node, line.trim_end_matches(';'));
            self.doc(node, from);
        }
    }

    /// `our $NAME` and `our ($A, @B)`.
    fn ours(&mut self, at: usize) {
        let to = self.statement_end(at + 1);
        let list = match self.get(at + 1) {
            Some(t) if t.is("(") => at + 2..t.pair.min(self.tokens.len()),
            _ => at + 1..at + 2,
        };
        let from = self.tokens[at].at;
        let single = list.len() == 1;
        for i in list {
            let Some(token) = self.get(i).filter(|t| t.kind == Kind::Var) else {
                continue;
            };
            let name = token.text.trim_start_matches(['$', '@', '%', '*']);
            let known = [
                "ISA",
                "EXPORT",
                "EXPORT_OK",
                "EXPORT_TAGS",
                "VERSION",
                "AUTHORITY",
            ];
            if !plain(name) || known.contains(&name) || name == "_" {
                continue;
            }
            // Only the first of the same name counts.
            let start = if single { from } else { token.at };
            let qualified = self.qualified(name);
            let twice = |n: &Value| n["kind"] == "variable" && n["qualifiedName"] == *qualified;
            if self.sheet.nodes.iter().any(twice) || self.frames.iter().any(|f| f.sub.is_some()) {
                continue;
            }
            let node = self.declare_sub("variable", name, start, to.max(start));
            let text = &self.sheet.source[from..to.max(from)];
            let line = text.lines().next().unwrap_or_default();
            self.sheet.signature(node, line.trim_end_matches(';'));
            self.doc(node, from);
        }
    }

    /// A list of a package that Perl or Exporter reads.
    fn special(&mut self, at: usize) {
        let token = &self.tokens[at];
        let Some((sigil, name)) = token.text.split_at_checked(1) else {
            return;
        };
        let (package, name) = match name.rsplit_once("::") {
            Some((package, name)) => (Some(tidy(package)), name),
            None => (None, name),
        };
        if !matches!(
            (sigil, name),
            ("@", "ISA" | "EXPORT" | "EXPORT_OK") | ("%", "EXPORT_TAGS")
        ) {
            return;
        }
        let pushed =
            (self.back(at, 1)).is_some_and(|t| t.word("push") || t.is("(")) && self.op(at + 1, ",");
        let mut next = at + 1;
        while self.op(next, ")") {
            next += 1;
        }
        // `Readonly::Array our @EXPORT_OK => ...`
        let by = at - usize::from(self.back(at, 1).is_some_and(|t| t.word("our")));
        let fixed = self.op(next, "=>")
            && self.back(by, 1).is_some_and(|t| {
                t.kind == Kind::Word && (t.text.starts_with("Readonly") || t.text == "const")
            });
        if !pushed && !fixed && !self.op(next, "=") {
            return;
        }
        let from = next + 1;
        let listed = match self.op(from, "(") {
            true => self.strings(from + 1),
            false => self.strings(from),
        };
        let index = match package {
            Some(package) => self.package_named(package),
            None => self.package,
        };
        match name {
            "ISA" => {
                for (name, at) in listed {
                    if module(name) {
                        self.packages[index].class = true;
                        self.packages[index].isa.push(name.into());
                        self.class_use(name, at, "extends");
                    }
                }
            }
            "EXPORT_TAGS" => self.tags(index, from),
            _ => {
                let end = self.statement_end(at);
                let end = (at..self.tokens.len()).find(|i| self.tokens[*i].at >= end - 1);
                let (listed, names) = self.exports_of(from, end.unwrap_or(self.tokens.len()));
                let own = &mut self.packages[index];
                match name {
                    "EXPORT" => own.default.extend(names),
                    _ => own.allowed.extend(names),
                }
                self.exported(&listed);
            }
        }
    }

    /// The groups that `use Module -all` asks for. `name => { -as => 'other' }` is an alias.
    fn groups(&mut self, from: usize, module: &str) -> Vec<Value> {
        let mut found = Vec::new();
        let mut at = from + usize::from(self.op(from, "("));
        while let Some(token) = self.get(at) {
            let options = Some(at + 2).filter(|o| self.op(at + 1, "=>") && self.op(*o, "{"));
            let close = options.map(|o| self.tokens[o].pair);
            let within = options.unwrap_or(at)..close.unwrap_or(at).min(self.tokens.len());
            let option = |name: &str| {
                let named = |t: &Token| t.text == name || t.text.strip_prefix('-') == Some(name);
                let mut keys = within.clone().filter(|i| self.op(i + 1, "=>"));
                keys.find(|i| named(&self.tokens[*i]))
            };
            match token.kind {
                Kind::Op if matches!(token.text, ";" | ")" | "}") => break,
                Kind::Op if matches!(token.text, "(" | "[" | "{") => at = token.pair,
                Kind::Word if self.back(at, 1).is_some_and(|t| t.is("-")) => {
                    // With a prefix the names are others.
                    if option("prefix").or(option("suffix")).is_none() {
                        found.push(format!("-{}", token.text).into());
                    }
                }
                Kind::Word | Kind::Text { plain: true } if plain(token.text) => {
                    let other = option("as").and_then(|i| self.get(i + 2));
                    let other = other.filter(|t| t.kind == Kind::Text { plain: true });
                    if let Some(other) = other.filter(|t| plain(t.text)) {
                        let whole = format!("{module}::{}", token.text);
                        let row = json!([other.text, whole, self.package]);
                        self.own().aliases.push(row);
                    }
                }
                _ => {}
            }
            at = close.unwrap_or(at).saturating_add(1);
        }
        found
    }

    /// What Sub::Exporter is told to export, in the arguments between a token and a place.
    fn exporter(&mut self, at: usize, end: usize) {
        let to = self.tokens.partition_point(|t| t.at < end);
        let mut known = false;
        for i in at..to {
            let token = &self.tokens[i];
            if token.kind != Kind::Word || !self.op(i + 1, "=>") {
                continue;
            }
            let open = i + 2;
            if !self.op(open, "[") && !self.op(open, "{") {
                continue;
            }
            match token.text {
                "exports" | "setup" if token.text == "exports" || self.op(open, "[") => {
                    let (listed, names) = self.entries(open);
                    self.own().allowed.extend(names);
                    self.exported(&listed);
                    known = true;
                }
                "groups" => {
                    let close = self.tokens[open].pair.min(to);
                    let mut at = open + 1;
                    while at < close {
                        let value = at + 2;
                        if self.op(at + 1, "=>") && self.op(value, "[") {
                            let name = self.tokens[at].text.to_owned();
                            let (listed, names) = self.entries(value);
                            if name == "default" {
                                self.own().default.push(":default".into());
                            }
                            self.own().tags.insert(name, names);
                            self.exported(&listed);
                            at = self.tokens[value].pair;
                        } else if self.op(at, "{") || self.op(at, "(") || self.op(at, "[") {
                            at = self.tokens[at].pair;
                        }
                        at = at.saturating_add(1);
                    }
                    known = true;
                }
                _ => {}
            }
        }
        if known {
            // There is always a group of all.
            let all = || vec!["@EXPORT_OK".to_owned()];
            self.own().tags.entry("all".into()).or_insert_with(all);
        }
    }

    /// The names in a list of Sub::Exporter, without what makes them or changes them. `-name`
    /// and `:name` are groups.
    fn entries(&self, open: usize) -> (Vec<(&'a str, usize)>, Vec<String>) {
        let (mut listed, mut names) = (Vec::new(), Vec::new());
        let close = self.tokens[open].pair.min(self.tokens.len());
        let mut at = open + 1;
        while at < close {
            let token = &self.tokens[at];
            let mut found: Vec<(&'a str, usize)> = Vec::new();
            match token.kind {
                Kind::Op if matches!(token.text, "(" | "[" | "{") => at = token.pair,
                // The name of a method that makes the sub.
                Kind::Text { .. } if self.op(at - 1, "\\") => {}
                Kind::Text { plain: true } => found.push((token.text, token.at)),
                Kind::Words => found.extend(words(token)),
                Kind::Word if self.op(at - 1, "-") => names.push(format!(":{}", token.text)),
                Kind::Word if self.op(at + 1, "=>") => found.push((token.text, token.at)),
                _ => {}
            }
            for (name, place) in found {
                match name.strip_prefix(['-', ':']) {
                    Some(group) => names.push(format!(":{group}")),
                    None => {
                        names.push(name.trim_start_matches('&').to_owned());
                        listed.push((name, place));
                    }
                }
            }
            at = at.saturating_add(1);
        }
        (listed, names)
    }

    /// The names between two tokens, and the same with the other lists that they take in:
    /// `@EXPORT`, `:tag` and `%` for all tags.
    fn exports_of(&self, from: usize, to: usize) -> (Vec<(&'a str, usize)>, Vec<String>) {
        let (mut listed, mut names) = (Vec::new(), Vec::new());
        for at in from..to.min(self.tokens.len()) {
            let token = &self.tokens[at];
            let start = listed.len();
            match token.kind {
                Kind::Text { plain: true } if !self.op(at + 1, "}") => {
                    listed.push((token.text, token.at));
                }
                Kind::Words => listed.extend(words(token)),
                Kind::Word if matches!(token.text, "if" | "unless" | "grep") => break,
                Kind::Var => match token.text {
                    "@EXPORT" | "@EXPORT_OK" => names.push(token.text.to_owned()),
                    "%EXPORT_TAGS" => names.push("%".to_owned()),
                    "$EXPORT_TAGS" if self.op(at + 1, "{") => {
                        let tag = self.get(at + 2).map_or("", |t| t.text);
                        names.push(format!(":{tag}"));
                    }
                    _ => {}
                },
                _ => {}
            }
            let own = listed[start..].iter();
            names.extend(own.map(|(n, _)| n.trim_start_matches('&').to_owned()));
        }
        (listed, names)
    }

    /// Names of subs in an export list are uses of them.
    fn exported(&mut self, listed: &[(&str, usize)]) {
        for (name, at) in listed {
            let name = name.strip_prefix('&').unwrap_or(name);
            if plain(name) {
                self.call(name, *at, "references", false);
            }
        }
    }

    fn tags(&mut self, index: usize, open: usize) {
        let Some(close) = self.get(open).map(|t| t.pair.min(self.tokens.len())) else {
            return;
        };
        let mut at = open + 1;
        while at + 2 < close {
            if self.op(at + 1, "=>") {
                let name = self.tokens[at].text.to_owned();
                let end = match self.op(at + 2, "[") {
                    true => self.tokens[at + 2].pair,
                    false => at + 4,
                };
                let (list, names) = self.exports_of(at + 2, end);
                self.packages[index].tags.insert(name, names);
                self.exported(&list);
                at = self.tokens[at + 2].pair.min(close).max(at + 2);
            }
            at += 1;
        }
    }

    /// `*name = sub { ... }` and `*name = \&other`. With `local` the name has its old meaning
    /// again after the block, so that is no declaration.
    fn glob(&mut self, at: usize) {
        let token = &self.tokens[at];
        let name = tidy(&token.text[1..]);
        if !token.text.starts_with('*') || !self.op(at + 1, "=") || name.is_empty() {
            return;
        }
        if self.back(at, 1).is_some_and(|t| t.word("local")) {
            return;
        }
        let Some(value) = self.get(at + 2) else {
            return;
        };
        if value.word("sub") {
            let to = self.statement_end(at + 1);
            let node = self.declare_sub("function", name, token.at, to);
            self.sheet
                .signature(node, &self.sheet.source[token.at..value.at + 3]);
            self.doc(node, token.at);
            self.add_sub(name, node, false);
        } else if value.is("\\") {
            if let Some(other) = self.get(at + 3).filter(|t| t.text.starts_with('&')) {
                let (package, name) = match name.rsplit_once("::") {
                    Some((package, name)) => (self.package_named(tidy(package)), name),
                    None => (self.package, name),
                };
                let row = json!([name, &other.text[1..], self.package]);
                self.packages[package].aliases.push(row);
            }
        }
    }

    /// Read one token, and give the one to go on at.
    fn token(&mut self, at: usize) -> usize {
        let token = &self.tokens[at];
        match token.kind {
            Kind::Word => self.word(at),
            Kind::Var => {
                self.var(at);
                at + 1
            }
            Kind::Op => {
                self.operator(at);
                at + 1
            }
            _ => at + 1,
        }
    }

    fn var(&mut self, at: usize) {
        let token = &self.tokens[at];
        match token.text.as_bytes()[0] {
            b'&' => {
                let name = token.text[1..].trim_start_matches("::");
                let taken = self
                    .back(at, 1)
                    .is_some_and(|t| t.is("\\") || t.word("defined"));
                let kind = if taken { "references" } else { "calls" };
                self.call(name, token.at, kind, true);
            }
            b'*' => self.glob(at),
            b'@' | b'%' => self.special(at),
            // `$EXPORT_TAGS{name} = [...]`
            b'$' if token.text == "$EXPORT_TAGS" && self.op(at + 4, "=") => {
                if let Some(name) = self.get(at + 2) {
                    let end = self.statement_end(at);
                    let end = (at..self.tokens.len()).find(|i| self.tokens[*i].at >= end - 1);
                    let end = end.unwrap_or(self.tokens.len());
                    let (listed, names) = self.exports_of(at + 5, end);
                    let own = self.own();
                    own.tags.insert(name.text.to_owned(), names);
                    self.exported(&listed);
                }
            }
            _ => {}
        }
        let my =
            |t: &Token| t.kind == Kind::Word && matches!(t.text, "my" | "state" | "our" | "field");
        if self.back(at, 1).is_some_and(my) && token.text.starts_with('$') {
            self.set(token.text, None, true);
        }
    }

    fn operator(&mut self, at: usize) {
        let token = &self.tokens[at];
        match token.text {
            "{" => self.open_block(at),
            "}" => {
                if self.frames.last().is_some_and(|f| f.close == at) {
                    self.close_block(at);
                }
            }
            ";" => {
                self.settle(at);
                self.finish_attributes();
                let start = self.frame().start;
                self.frame().tail = self.statement(start, at);
                self.frame().start = at + 1;
            }
            ")" | "," | "||" | "//" | "&&" | "?" => {
                let start = self
                    .frames
                    .last()
                    .and_then(|f| f.goal.as_ref())
                    .map(|g| g.1);
                // `bless {}, $class` goes on.
                let blessing = token.text == ","
                    && start.is_some_and(|start| self.tokens[start].word("bless"));
                // Only outside of brackets within the value.
                let outside = start.is_some_and(|start| match token.text {
                    ")" => token.pair < start,
                    _ => !blessing && self.level(start, at),
                });
                if outside {
                    match token.text {
                        "?" | "&&" | "," if self.returning() => {
                            self.frame().goal = None;
                            self.returned(None);
                        }
                        "?" | "&&" => {
                            if let Some((Goal::Variable(name, fresh), _)) = self.frame().goal.take()
                            {
                                self.set(&name, None, fresh);
                            }
                        }
                        _ => self.settle(at),
                    }
                }
            }
            "=" | "||=" | "//=" => self.assign(at),
            "->" => self.arrow(at),
            _ => {}
        }
    }

    fn returning(&self) -> bool {
        let goal = self.frames.last().and_then(|f| f.goal.as_ref());
        matches!(goal, Some((Goal::Return, _)))
    }

    /// Whether no bracket is open between two tokens.
    fn level(&self, start: usize, at: usize) -> bool {
        let mut next = start;
        while next < at {
            let token = &self.tokens[next];
            let opens = token.kind == Kind::Op && matches!(token.text, "(" | "[" | "{");
            next = if opens { token.pair.max(next) } else { next }.saturating_add(1);
        }
        next == at
    }

    fn finish_attributes(&mut self) {
        let returns = std::mem::take(&mut self.last);
        for sub in std::mem::take(&mut self.attributes) {
            if self.subs[sub].returns.is_empty() {
                self.subs[sub].returns = returns.clone();
            }
        }
    }

    fn assign(&mut self, at: usize) {
        let Some(target) = self.back(at, 1) else {
            return;
        };
        let first = self.get(at + 1);
        if target.kind == Kind::Var && target.text.starts_with('$') {
            let fresh = self
                .back(at, 2)
                .is_some_and(|t| t.word("my") || t.word("state"));
            // A part of a structure or of a longer expression.
            let before = self.back(at, 2 + usize::from(fresh));
            if before
                .is_some_and(|t| matches!(t.text, "->" | "$" | "@" | "%") && t.kind == Kind::Op)
            {
                return;
            }
            let name = target.text.to_owned();
            if first.is_some_and(|t| t.word("shift"))
                && !self.op(at + 2, "->")
                && !self.op(at + 4, "->")
            {
                let own = SELF.contains(&target.text) && self.takes_invocant(at + 1);
                let given = self.get(at + 2).is_some_and(|t| t.kind == Kind::Var);
                let class = (own && !given).then(|| Class::new("$"));
                self.set(&name, class, fresh);
                return;
            }
            if first.is_some_and(|t| t.text == "$_") && self.op(at + 2, "[") {
                let own = SELF.contains(&target.text)
                    && self.in_method()
                    && self.get(at + 3).is_some_and(|t| t.text == "0");
                self.set(&name, own.then(|| Class::new("$")), fresh);
                return;
            }
            self.frame().goal = Some((Goal::Variable(name, fresh), at + 1));
        } else if target.is(")") && target.pair != usize::MAX {
            // `my ($self, $other) = @_;`
            let open = target.pair;
            let fresh = open > 0 && self.back(open, 1).is_some_and(|t| t.word("my"));
            // Also `= (shift, shift);` and `= shift;`
            let listed = first.is_some_and(|t| t.is("("));
            let shift = at + 1 + usize::from(listed);
            let arguments = first.is_some_and(|t| t.text == "@_") && self.op(at + 2, ";")
                || self.get(shift).is_some_and(|t| t.word("shift"))
                    && !self.op(shift + 1, "->")
                    && self.takes_invocant(shift);
            let names: Vec<_> = self.tokens[open..at]
                .iter()
                .filter(|t| t.kind == Kind::Var && t.text.starts_with('$'))
                .map(|t| t.text.to_owned())
                .collect();
            for (i, name) in names.iter().enumerate() {
                let own = arguments && self.in_method() && SELF.contains(&name.as_str());
                // `around` gives the first method before the object.
                let own = own && (i == 0 || i == 1 && names[0] == "$orig" || names[0] == "$next");
                self.set(name, own.then(|| Class::new("$")), fresh);
            }
        }
    }

    /// `receiver->name(...)`.
    fn arrow(&mut self, at: usize) {
        let Some(name) = self.get(at + 1).filter(|t| t.kind == Kind::Word) else {
            return;
        };
        let receiver = at.checked_sub(1).and_then(|b| self.value_at(b));
        let open = self
            .get(at + 2)
            .filter(|t| t.is("(") && t.pair != usize::MAX);
        let end = open.map_or(at + 1, |t| t.pair);
        let given = open.is_some_and(|t| t.pair > at + 3);
        if let Some(own) = name.text.strip_prefix("SUPER::") {
            let facts = self.facts("super");
            self.sheet
                .add_use(self.owner, "calls", own, facts, name.at + "SUPER::".len());
            if let Some((start, class)) = receiver {
                let next = match own {
                    // What the constructor above gives is of this class.
                    "new" => class,
                    _ => class.step(name.text, given),
                };
                self.ends.insert(end, (start, next));
            }
            return;
        }
        if name.text.contains("::") {
            self.call(name.text, name.at, "calls", true);
            return;
        }
        if name.text == "setup_import_methods" {
            // Moose::Exporter exports the subs of `as_is` as they are, without being asked.
            for i in at + 3..end {
                if self.tokens[i].word("as_is") && self.op(i + 1, "=>") && self.op(i + 2, "[") {
                    let (listed, names) = self.entries(i + 2);
                    self.own().default.extend(names);
                    self.exported(&listed);
                }
            }
        }
        // The class itself is used where it is written.
        let before = &self.tokens[at - 1];
        let written = matches!(before.kind, Kind::Word | Kind::Text { plain: true });
        let class = receiver.as_ref().map(|(_, c)| c);
        if written && class.is_some_and(|c| c.base == tidy(before.text) && c.steps.is_empty()) {
            let kind = if name.text == "new" {
                "instantiates"
            } else {
                "references"
            };
            self.class_use(before.text, before.at, kind);
        }
        self.method(name.text, name.at, class);
        if written && name.text == "import" {
            // `Module->import(...)` does what `use` does.
            let names = open.map(|_| self.strings(at + 3)).unwrap_or_default();
            let names: Vec<_> = names.iter().map(|n| Value::from(n.0)).collect();
            let names = if names.is_empty() {
                Value::Null
            } else {
                names.into()
            };
            let row = json!([tidy(before.text), names]);
            self.own().imports.push(row);
        }
        if let Some((start, class)) = receiver {
            self.ends.insert(end, (start, class.step(name.text, given)));
        }
    }

    fn word(&mut self, at: usize) -> usize {
        let token = &self.tokens[at];
        let previous = self.back(at, 1);
        if previous.is_some_and(|t| t.is("->")) {
            return at + 1;
        }
        // A key.
        if self.op(at + 1, "=>") {
            return at + 1;
        }
        let key = previous.is_some_and(|t| t.is("{") && t.brace == Brace::Subscript)
            && self.op(at + 1, "}");
        if key {
            return at + 1;
        }
        let start = self.starts(at);
        match token.text {
            "package" => return self.open_package(at, false).unwrap_or(at + 1),
            "class" | "role" if start => {
                if self.get(at + 1).is_some_and(|t| t.kind == Kind::Word) {
                    return self.open_package(at, true).unwrap_or(at + 1);
                }
            }
            "sub" => return self.open_sub(at).unwrap_or(at + 1),
            "method" | "fun" if start || token.text == "method" => {
                let named = self.get(at + 1).is_some_and(|t| t.kind == Kind::Word);
                let next = self.get(at + 1 + usize::from(named));
                if next.is_some_and(|t| t.is("(") || t.is("{") || t.is(":")) && (named || !start) {
                    if let Some(next) = self.open_sub(at) {
                        return next;
                    }
                }
            }
            "field" if start && self.get(at + 1).is_some_and(|t| t.kind == Kind::Var) => {
                let name = self.tokens[at + 1].text.trim_start_matches(['$', '@', '%']);
                let to = self.statement_end(at);
                let node = self.declare_sub("field", name, token.at, to);
                let text = &self.sheet.source[token.at..to];
                self.sheet.signature(node, text.trim_end_matches(';'));
                self.doc(node, token.at);
                return at + 1;
            }
            "use" | "no" if start => return self.uses(at).unwrap_or_else(|| self.skip(at)),
            "our" => {
                self.ours(at);
                return at + 1;
            }
            "require" | "do" => {
                self.require(at);
                return at + 1;
            }
            "return" => {
                self.frame().goal = Some((Goal::Return, at + 1));
                return at + 1;
            }
            "if" | "unless" | "or" | "and" | "for" | "foreach" | "while" | "until" => {
                self.settle(at);
                return at + 1;
            }
            "has" if start => {
                self.has(at);
            }
            "extends" | "with" if start => {
                let from = at + 1 + usize::from(self.op(at + 1, "("));
                for (name, place) in self.strings(from) {
                    if !module(name) {
                        continue;
                    }
                    self.own().class = true;
                    self.loads.push(name.into());
                    let own = self.own();
                    match token.text {
                        "extends" => own.isa.push(name.into()),
                        _ => own.roles.push(name.into()),
                    }
                    self.class_use(name, place, "extends");
                }
            }
            "bless" => self.own().class = true,
            "shift" if !self.get(at + 1).is_some_and(|t| t.text.starts_with('@')) => {
                let body = |f: &&mut Frame| f.sub.is_some() || f.anonymous;
                if let Some(frame) = self.frames.iter_mut().rev().find(body) {
                    frame.shifted.get_or_insert(at);
                }
            }
            "use_ok" | "require_ok" => self.tested(at),
            "Exporter::export_ok_tags" | "Exporter::export_tags" => {
                let end = self
                    .get(at + 1)
                    .filter(|t| t.is("("))
                    .map_or(at, |t| t.pair);
                let (listed, mut names) = self.exports_of(at + 1, end);
                names.retain(|n| n == "%");
                names.extend(listed.iter().map(|(n, _)| format!(":{n}")));
                let own = self.own();
                match token.text {
                    "Exporter::export_tags" => own.default.extend(names),
                    _ => own.allowed.extend(names),
                }
            }
            "Sub::Exporter::setup_exporter" | "setup_exporter" => {
                self.exporter(at, self.statement_end(at));
            }
            _ => {}
        }
        if builtin(token.text) {
            return at + 1;
        }
        // `Class->method`, which can also be the call of a sub, and `Class::->method`
        if self.op(at + 1, "->") && plain(token.text) {
            self.call(token.text, token.at, "calls", false);
        }
        if self.op(at + 1, "->") || token.text.ends_with("::") {
            return at + 1;
        }
        // `LABEL:`
        if start && self.op(at + 1, ":") {
            return at + 1;
        }
        let called = self.op(at + 1, "(");
        // `new Class(...)`
        let class = self
            .get(at + 1)
            .filter(|t| t.kind == Kind::Word && !builtin(t.text));
        if let Some(class) = class.filter(|_| token.text == "new") {
            let name = tidy(class.text);
            if module(name) {
                let open = self
                    .get(at + 2)
                    .filter(|t| t.is("(") && t.pair != usize::MAX);
                let end = open.map_or(at + 1, |t| t.pair);
                self.class_use(name, class.at, "instantiates");
                self.method("new", token.at, Some(&Class::new(name)));
                self.ends
                    .insert(end, (at, Class::new(name).step("new", false)));
                return at + 2;
            }
        }
        self.call(token.text, token.at, "calls", called);
        if called && self.tokens[at + 1].pair != usize::MAX {
            let base = Class::new(&format!("&{}", token.text));
            self.ends.insert(self.tokens[at + 1].pair, (at, base));
        }
        at + 1
    }

    /// The end of a statement that has nothing more to read.
    fn skip(&mut self, mut at: usize) -> usize {
        while let Some(token) = self.get(at) {
            if token.is(";") || token.is("}") {
                return at;
            }
            let opens = token.kind == Kind::Op && matches!(token.text, "(" | "[" | "{");
            at = if opens { token.pair.max(at) } else { at }.saturating_add(1);
        }
        self.tokens.len()
    }

    /// `require Module;`, `require "file.pl";` and `do "file.pl";`.
    fn require(&mut self, at: usize) {
        let next = at + 1 + usize::from(self.op(at + 1, "("));
        let Some(token) = self.get(next) else { return };
        let words = self.tokens[at].text;
        match token.kind {
            Kind::Word if words == "require" && !builtin(token.text) => {
                let name = tidy(token.text).to_owned();
                if module(&name) && !self.op(next + 1, "->") && !self.op(next + 1, "(") {
                    let facts = json!({"want": "module"});
                    self.sheet
                        .add_use(self.owner, "imports", &name, facts, token.at);
                    self.loads.push(name.as_str().into());
                }
            }
            Kind::Text { plain } => {
                let here = ["$Bin/", "$FindBin::Bin/", "${Bin}/"];
                let rest = here.iter().find_map(|h| token.text.strip_prefix(h));
                let path = match rest {
                    Some(rest) if !rest.contains(['$', '@']) => rest,
                    None if plain => token.text,
                    _ => return,
                };
                if path.contains(['\n', ' ']) || !path.contains('.') {
                    return;
                }
                let short = path.rsplit('/').next().unwrap_or(path);
                let facts = json!({"want": "file", "path": path});
                self.sheet
                    .add_use(self.owner, "imports", short, facts, token.at);
                self.loads.push(json!([path]));
            }
            _ => {}
        }
    }
}

/// Whether the first line of a source names Perl.
fn script(source: &str) -> bool {
    let first = source.lines().next().unwrap_or_default();
    first.starts_with("#!") && first.contains("perl")
}

/// Whether a file without an extension is a script of Perl.
pub fn is(path: &str, source: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    !name.contains('.') && script(source)
}

fn strings(list: &[String]) -> Value {
    list.iter()
        .map(|s| Value::from(s.as_str()))
        .collect::<Vec<_>>()
        .into()
}

pub fn extract(path: &str, source: &str, hints: bool) -> Result<Value, String> {
    let (tokens, end) = lex::lex(source);
    let main = Package {
        name: "main".into(),
        ..Package::default()
    };
    let file = Frame {
        close: usize::MAX,
        package: 0,
        owner: 0,
        sub: None,
        anonymous: false,
        method: false,
        variables: FastMap::default(),
        shifted: None,
        returns: Returns::new(),
        start: 0,
        goal: None,
        opened: None,
        tail: None,
    };
    let mut reader = Reader {
        tokens: &tokens,
        sheet: Sheet::new(path, source, "perl")?,
        packages: vec![main],
        subs: Vec::new(),
        frames: vec![file],
        package: 0,
        owner: 0,
        loads: Vec::new(),
        libraries: Vec::new(),
        ends: FastMap::default(),
        last: Returns::new(),
        called: Vec::new(),
        named: FastSet::default(),
        attributes: Vec::new(),
        bodies: FastMap::default(),
        end: source[..end].trim_end().len(),
    };
    let mut at = 0;
    while at < tokens.len() {
        at = reader.token(at).max(at + 1);
    }
    let open: Vec<_> = reader.frames.iter().filter_map(|f| f.opened).collect();
    for node in open {
        reader.finish_package(Some(node), reader.end);
    }
    let made: FastSet<usize> = (reader.subs.iter().filter(|s| s.name == "new"))
        .map(|s| s.package)
        .collect();
    let mut packages = Vec::new();
    for own in &mut reader.packages {
        own.expand();
    }
    for (i, own) in reader.packages.iter().enumerate() {
        if let Some(node) = own.node.filter(|_| own.class || made.contains(&i)) {
            reader.sheet.nodes[node]["kind"] = "class".into();
        }
        let mut row = json!({"name": own.name.as_str()});
        if let Some(node) = own.node {
            row["node"] = node.into();
        }
        let mut put = |key: &str, list: Vec<Value>| {
            if !list.is_empty() {
                row[key] = list.into();
            }
        };
        let texts = |list: &[String]| list.iter().map(|s| Value::from(s.as_str())).collect();
        put("isa", texts(&own.isa));
        put("roles", texts(&own.roles));
        put("default", texts(&own.default));
        put("allowed", texts(&own.allowed));
        put("imports", own.imports.clone());
        put("aliases", own.aliases.clone());
        let mut tags: Vec<_> = own.tags.iter().collect();
        tags.sort();
        let tags = tags.iter().map(|(n, l)| json!([n.as_str(), strings(l)]));
        put("tags", tags.collect());
        packages.push(row);
    }
    let subs = reader.subs.iter().map(|s| {
        let mark = if s.fluent { 2 } else { u64::from(s.attribute) };
        let returns = s.returns.iter().map(Class::value).collect::<Vec<_>>();
        json!([s.package, s.name.as_str(), s.node, returns, mark])
    });
    let mut facts = Map::new();
    facts.insert("packages".into(), packages.into());
    let mut named: Vec<_> = reader.named.iter().collect();
    named.sort();
    let named = named.iter().map(|(c, n)| json!([c.as_str(), n.as_str()]));
    let lists = [
        ("named", named.collect::<Vec<_>>()),
        ("subs", subs.collect::<Vec<_>>()),
        ("loads", reader.loads),
        ("libraries", reader.libraries),
        ("called", reader.called.iter().map(|c| strings(c)).collect()),
    ];
    for (name, list) in lists {
        if !list.is_empty() {
            facts.insert(name.into(), list.into());
        }
    }
    Ok(reader.sheet.finish(hints, facts))
}
