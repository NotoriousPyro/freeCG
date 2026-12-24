// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Hide macros that the grammar cannot parse without a preprocessor.
//!
//! `class API Name {` parses as a function, and `API int f(void);` loses its name.
//! The reference blanks such macros before parsing (SpannerCG's src/extraction/languages/c-cpp.ts).
//! This does the same for the common shapes by looking at tokens. Every macro is
//! replaced by spaces of equal length, so all positions stay valid.

use std::borrow::Cow;

use super::tokens::{scan, shouts, statement, tokens, Directive, Kind, Token};

fn qualifier(text: &str) -> bool {
    matches!(
        text,
        "const" | "override" | "final" | "noexcept" | "volatile" | "&" | "&&"
    )
}

/// What a pair of braces holds.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    /// A file, a namespace or `extern "C"`.
    Space,
    /// A class, with the place of its name.
    Class(usize),
    /// An enum or an initializer.
    List,
    Code,
}

struct Reader<'s> {
    tokens: Vec<Token<'s>>,
    /// Byte ranges to blank.
    hidden: Vec<(usize, usize)>,
    /// Text that replaces the bytes at a place.
    written: Vec<(usize, &'static str)>,
}

/// Words in front of a declaration that are no types. A macro next to one is no type either.
fn specifier(text: &str) -> bool {
    matches!(
        text,
        "static"
            | "inline"
            | "extern"
            | "virtual"
            | "explicit"
            | "constexpr"
            | "friend"
            | "register"
            | "mutable"
            | "thread_local"
            | "__inline"
            | "__forceinline"
            | "__extension__"
    )
}

/// Words that start a type. The word in front of one is no type.
fn builtin(text: &str) -> bool {
    matches!(
        text,
        "void"
            | "bool"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "auto"
            | "struct"
            | "class"
            | "enum"
            | "union"
            | "typename"
    )
}

/// Whether the innermost braces around a place are those of an enum.
pub(super) fn enumerates(tokens: &[Token<'_>], at: usize) -> bool {
    let mut depth = 0;
    let mut at = at;
    while at > 0 {
        at -= 1;
        match tokens[at].text {
            "}" => depth += 1,
            "{" if depth > 0 => depth -= 1,
            "{" => break,
            ";" if depth == 0 => return false,
            _ => {}
        }
    }
    tokens[..at]
        .iter()
        .rev()
        .take(8)
        .take_while(|t| t.kind == Kind::Word || matches!(t.text, ":" | "::"))
        .any(|t| t.text == "enum")
}

impl Reader<'_> {
    fn text(&self, at: usize) -> &str {
        self.tokens.get(at).map_or("", |t| t.text)
    }

    fn word(&self, at: usize) -> bool {
        self.tokens.get(at).is_some_and(|t| t.kind == Kind::Word)
    }

    /// Position after a balanced group that opens at `at`.
    fn after(&self, at: usize) -> usize {
        let mut depth = 0;
        for next in at..self.tokens.len().min(at + 4000) {
            match self.text(next) {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    depth -= 1;
                    if depth == 0 {
                        return next + 1;
                    }
                }
                _ => {}
            }
        }
        self.tokens.len()
    }

    fn hide(&mut self, from: usize, to: usize) {
        let last = &self.tokens[to - 1];
        let range = (self.tokens[from].at, last.at + last.text.len());
        self.hidden.push(range);
    }

    /// Position after `<...>` that opens at `at`.
    fn arguments(&self, mut at: usize) -> Option<usize> {
        let limit = at + 60;
        let mut depth = 0;
        while at < limit {
            match self.text(at) {
                "<" => depth += 1,
                ">" => depth -= 1,
                "" | ";" | "{" => return None,
                _ => {}
            }
            at += 1;
            if depth == 0 {
                return Some(at);
            }
        }
        None
    }

    /// `type name(` or `type *name(` or `type Class::name(` or `Class::Class(` starts here.
    fn declares(&self, mut at: usize, level: Level) -> bool {
        let from = at;
        let mut words = 0;
        while at < self.tokens.len() {
            match self.text(at) {
                "(" => {
                    if words > 1 {
                        return true;
                    }
                    let name = self.text(at.wrapping_sub(1));
                    // `int (name)(void)` too.
                    return words == 1
                        && (self.word(at + 1)
                            && self.text(at + 2) == ")"
                            && self.text(at + 3) == "("
                            // A constructor.
                            || self.text(self.after(at)) == ":"
                            || at > from + 2
                                && self.text(at - 2) == "::"
                                && self.text(at - 3) == name
                            || matches!(level, Level::Class(own) if self.text(own) == name));
                }
                "operator" => return words > 0,
                "*" | "&" | "&&" if words > 0 => {}
                "::" => words -= i32::from(words > 0),
                "<" => match self.arguments(at) {
                    Some(end) => at = end - 1,
                    None => return false,
                },
                text if self.word(at) && !statement(text) => words += 1,
                "struct" | "enum" | "union" | "class" => {}
                _ => return false,
            }
            at += 1;
        }
        false
    }

    /// `Type name;` or `Type *name;` or `Type name = ...` starts here.
    fn variable(&self, mut at: usize) -> bool {
        let mut words = 0;
        loop {
            let text = self.text(at);
            if words == 0 && text != "const" && qualifier(text) {
                return false;
            }
            if text == "::" {
                words -= i32::from(words > 0);
            } else if text == "<" && words > 0 {
                match self.arguments(at) {
                    Some(end) => at = end - 1,
                    None => return false,
                }
            } else if self.word(at) && !statement(text) {
                words += i32::from(text != "const");
            } else {
                break;
            }
            at += 1;
        }
        let ends = |at: usize| matches!(self.text(at), ";" | "," | "=" | "[" | "{");
        if matches!(self.text(at), "*" | "&") {
            while matches!(self.text(at), "*" | "&" | "const") {
                at += 1;
            }
            return words > 0 && self.word(at) && ends(at + 1);
        }
        words > 1 && ends(at)
    }

    /// Whether a declaration or statement can start here.
    fn starts(&self, at: usize) -> bool {
        at == 0
            || matches!(self.text(at - 1), ";" | "}" | "{" | ":" | ">")
            || specifier(self.text(at - 1))
            || self.text(at - 1) == "]" && at > 1 && self.text(at - 2) == "]"
            || self.text(at - 1).starts_with('"') && at > 1 && self.text(at - 2) == "extern"
            || self.tokens[at].first && self.ended(at)
    }

    /// The previous line ended with a hidden macro.
    fn ended(&self, at: usize) -> bool {
        let last = &self.tokens[at - 1];
        self.hidden
            .last()
            .is_some_and(|&(_, end)| end == last.at + last.text.len())
    }

    /// What the braces that open at `at` hold.
    fn level(&self, at: usize, outer: Level) -> Level {
        let mut back = at;
        while back > 0 && (qualifier(self.text(back - 1)) || self.trailing(back - 1)) {
            back -= 1;
        }
        let Some(last) = back.checked_sub(1) else {
            return Level::Code;
        };
        match self.text(last) {
            ")" | "else" | "do" | "try" | ";" | "{" => return Level::Code,
            "=" | "," | "(" | "[" | "]" | "return" => return Level::List,
            _ => {}
        }
        if matches!(outer, Level::Code | Level::List) && self.text(last) == "}" {
            return outer;
        }
        let mut class = None;
        let mut start = last + 1;
        while start > 0 && start + 80 > last {
            start -= 1;
            match self.text(start) {
                "namespace" => return Level::Space,
                "enum" => return Level::List,
                "extern" if self.text(start + 1).starts_with('"') => return Level::Space,
                // Those of template parameters are further to the left.
                "class" | "struct" | "union" if class.is_none() => class = Some(start),
                ";" | "{" | "}" => break,
                "->" => return Level::Code,
                ")" if class.is_none() => return Level::Code,
                _ => {}
            }
        }
        // The name is the last word in front of the bases.
        class.map_or(Level::List, |class| {
            let mut name = class + 1;
            for next in class + 1..=last {
                match self.text(next) {
                    ":" | "<" => break,
                    "final" => {}
                    _ if self.word(next) => name = next,
                    _ => {}
                }
            }
            Level::Class(name)
        })
    }

    /// Whether a group in parentheses has literals, as arguments of macros do. Those of a
    /// function can only have them as default values.
    fn literal(&self, from: usize, to: usize) -> bool {
        self.tokens[from..to].iter().any(|t| t.kind == Kind::Other)
            && self.tokens[from..to].iter().all(|t| t.text != "=")
    }

    fn scan(&mut self, cpp: bool) {
        // Open brackets, to tell declarations from arguments.
        let mut depth: Vec<usize> = Vec::new();
        let mut levels = vec![Level::Space];
        let mut at = 0;
        while at < self.tokens.len() {
            let text = self.text(at).to_owned();
            let next = self.text(at + 1).to_owned();
            let level = levels.last().copied().unwrap_or(Level::Space);
            match text.as_str() {
                "{" => {
                    depth.push(at);
                    levels.push(self.level(at, level));
                }
                "(" | "[" => {
                    depth.push(at);
                    levels.push(level);
                }
                ")" | "}" | "]" => {
                    depth.pop();
                    if levels.len() > 1 {
                        levels.pop();
                    }
                }
                _ => {}
            }
            let braces = depth.last().is_none_or(|&open| self.text(open) == "{");
            if cpp && matches!(text.as_str(), "class" | "struct" | "union") && shouts(&next) {
                let mut name = at + 2;
                if self.text(name) == "(" {
                    name = self.after(name);
                }
                let mut end = name + 1;
                while self.text(end) == "::" {
                    end += 2;
                }
                if self.text(end) == "<" {
                    while end < name + 40 && self.text(end) != ">" {
                        end += 1;
                    }
                    end += 1;
                }
                end += usize::from(self.text(end) == "final");
                if self.word(name) && matches!(self.text(end), ":" | "{") {
                    self.hide(at + 1, name);
                    at = name;
                    continue;
                }
            }
            if cpp
                && matches!(level, Level::Class(_))
                && text == "="
                && next == "0"
                && self.text(at + 2) == ";"
            {
                self.pure(at);
            }
            // `typedef int (API *callback)(void);`
            if text == "("
                && shouts(&next)
                && self.text(at + 2) == "*"
                && self.word(at + 3)
                && self.text(at + 4) == ")"
                && self.text(at + 5) == "("
                && at > 0
                && (self.word(at - 1) && !statement(self.text(at - 1)) || self.text(at - 1) == "*")
            {
                self.hide(at + 1, at + 2);
                at += 2;
                continue;
            }
            let string = |at: usize| {
                let start = self.text(at).trim_start_matches(['L', 'u', 'U', '8', 'R']);
                self.tokens.get(at).is_some_and(|t| t.kind == Kind::Other) && start.starts_with('"')
            };
            // `"%" PRId64 "\n"`
            if (shouts(&text) || text.starts_with("PRI") || text.starts_with("SCN"))
                && next != "("
                && !self.starts(at)
                && (at > 0 && string(at - 1) || string(at + 1) && !self.word(at.wrapping_sub(1)))
            {
                self.hide(at, at + 1);
                at += 1;
                continue;
            }
            if !shouts(&text) || !braces || next == "::" {
                if !cpp && self.iterates(at, &depth) {
                    let end = self.after(at + 1);
                    self.hide(at, end);
                    at = end;
                    continue;
                }
                // `template <class T, ENABLE_IF(sizeof(T) > 1)>`
                if cpp && shouts(&text) && next == "(" && at > 0 && self.text(at - 1) == "," {
                    let end = self.after(at + 1);
                    if self.text(end) == ">" && self.text(end + 1) != "(" {
                        self.hide(at - 1, end);
                        at = end;
                        continue;
                    }
                }
                at += 1;
                continue;
            }
            let call = next == "(";
            let end = if call { self.after(at + 1) } else { at + 1 };
            let previous = if at == 0 { "" } else { self.text(at - 1) };
            let typed = at > 0
                && (self.word(at - 1)
                    && !statement(previous)
                    && !specifier(previous)
                    && previous != "const"
                    || matches!(previous, "*" | ">" | "&"));
            let first = self.text(end);
            // `API int name(`. `HANDLE name(` has a type in capitals.
            let leads = self.starts(at)
                && (self.declares(end, level)
                    || !call && self.variable(end)
                    || !call && (specifier(first) || builtin(first))
                    || cpp && !call && matches!(first, "template" | "using" | "typedef")
                    || first == "~" && matches!(level, Level::Class(_)));
            // `int API name(` and `int API (name)(` and `int API operator+(`.
            let between = !call
                && typed
                && (self.word(at + 1) && self.text(at + 2) == "(" || next == "operator");
            // `f(int) NOTHROW {` and `int x GUARDED_BY(lock);`
            let trails = {
                let mut back = at;
                while back > 0 && (qualifier(self.text(back - 1)) || self.trailing(back - 1)) {
                    back -= 1;
                }
                let head = if back == 0 { "" } else { self.text(back - 1) };
                let named = back > 1
                    && self.word(back - 1)
                    && !builtin(self.text(back - 1))
                    && (self.word(back - 2) || matches!(self.text(back - 2), "*" | "&" | ">"))
                    && !specifier(self.text(back - 2))
                    && (self.text(back - 2) != "const"
                        || back > 2 && matches!(self.text(back - 3), "*" | "&"))
                    && !statement(self.text(back - 2));
                let follows = self.text(end);
                head == ")" && (follows == ":" && cpp && level != Level::Code || follows == "->")
                    || (head == ")" || call && (named && follows != "{" || head == "]"))
                        && (matches!(follows, ";" | "{" | "=")
                            || qualifier(follows)
                            || shouts(follows))
            };
            let starts = self.tokens[at].first && self.starts(at);
            let open = matches!(level, Level::Space | Level::Class(_));
            if call && starts && cpp && self.text(end) == "{" {
                if open && self.literal(at + 2, end - 1) {
                    // `TEST_CASE("name") {` defines a function.
                    self.hide(at + 2, end - 1);
                    at = end;
                    continue;
                }
                let plain = {
                    let mut depth = 0;
                    self.tokens[at + 1..end].iter().all(|t| {
                        depth += i32::from(matches!(t.text, "(" | "[" | "{"));
                        depth -= i32::from(matches!(t.text, ")" | "]" | "}"));
                        t.text != ";" && (t.text != "," || depth > 1)
                    })
                };
                if level == Level::Code && plain && end > at + 3 {
                    // `SECTION("name") {` is a block in a function.
                    self.hide(at, at + 1);
                    self.written.push((self.tokens[at].at, "if"));
                    at += 1;
                    continue;
                }
            }
            // `DEFINE_FLAG(int, size, 8);` has no form that the grammar knows. Outside of
            // a class, one without types reads as a call.
            let odd = call
                && starts
                && cpp
                && open
                && self.text(end) == ";"
                && self.literal(at + 2, end - 1)
                && (level != Level::Space
                    || (at + 1..end).any(|n| {
                        (builtin(self.text(n)) || matches!(self.text(n), "*" | "&" | "const"))
                            && (matches!(self.text(n + 1), "," | ")") || self.text(n) == "const")
                    }));
            if odd {
                self.hide(at, end + 1);
                at = end + 1;
                continue;
            }
            // A macro alone on its line, such as Q_OBJECT.
            let alone = (cpp || call)
                && starts
                && self.tokens.get(end).is_none_or(|t| t.first)
                && (self.word(end) || matches!(self.text(end), "}" | "~" | "" | "["));
            if leads || between || trails || alone {
                self.hide(at, end);
                at = end;
                continue;
            }
            at += 1;
        }
    }

    /// Part of an annotation that was hidden already.
    fn trailing(&self, at: usize) -> bool {
        let start = self.tokens[at].at;
        self.hidden
            .last()
            .is_some_and(|&(from, to)| from <= start && start < to)
    }

    /// `list_for_each(..) {` inside a C function.
    fn iterates(&self, at: usize, depth: &[usize]) -> bool {
        self.word(at)
            && self.text(at + 1) == "("
            && self.tokens[at].first
            && !depth.is_empty()
            && !matches!(self.text(at), "if" | "for" | "while" | "switch")
            && matches!(self.text(at.wrapping_sub(1)), ";" | "{" | "}" | ")")
            && depth.iter().all(|&open| self.text(open) == "{")
            && self.text(self.after(at + 1)) == "{"
            && depth
                .first()
                .is_some_and(|&open| open > 0 && !self.text(open - 1).starts_with('"'))
    }

    /// Give `virtual void f() = 0;` an empty body, so that it is a definition.
    fn pure(&mut self, at: usize) {
        let mut back = at;
        while back > 0 && (qualifier(self.text(back - 1)) || self.trailing(back - 1)) {
            back -= 1;
        }
        if back > 0 && self.text(back - 1) == ")" {
            self.written.push((self.tokens[at].at, "{"));
            self.written.push((self.tokens[at + 1].at, "}"));
            let end = self.tokens[at + 2].at;
            self.hidden.push((end, end + 1));
        }
    }
}

/// Lines that only a C++ compiler sees.
fn guarded(src: &str, cpp: bool) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    if !src.contains("__cplusplus") {
        return found;
    }
    let mut at = 0;
    let mut open = None;
    for line in src.split_inclusive('\n') {
        let text = line.trim();
        if let Some(directive) = text.strip_prefix('#').map(str::trim_start) {
            let opens = directive.strip_prefix("ifdef").map(str::trim) == Some("__cplusplus")
                || directive.starts_with("if")
                    && directive.contains("defined")
                    && directive.contains("__cplusplus")
                    && !directive.contains(['!', '&', '|']);
            if let (Some(from), true) = (open, directive.starts_with("endif")) {
                let body: &str = &src[from..at];
                // C++ needs only the unbalanced braces of `extern "C"` removed.
                let linkage = body
                    .lines()
                    .flat_map(|l| l.split("//").next().unwrap_or_default().split_whitespace())
                    .all(|w| matches!(w, "extern" | "\"C\"" | "{" | "}" | "\"C\"{"));
                if !cpp || linkage {
                    found.push((from, at));
                }
            }
            open = opens.then_some(at + line.len());
        }
        at += line.len();
    }
    found
}

/// A namespace with a body, as bytes between its braces.
pub(super) struct Space<'s> {
    pub from: usize,
    pub to: usize,
    pub name: &'s str,
    pub inline: bool,
    /// The name is that of a macro that opens namespaces.
    pub by_macro: bool,
}

/// Alternatives after the first branch of conditional directives.
fn alternatives(src: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut at = 0;
    for line in src.split_inclusive('\n') {
        if let Some(directive) = line.trim_start().strip_prefix('#').map(str::trim_start) {
            if directive.starts_with("if") {
                open.push(None);
            } else if directive.starts_with("el") {
                if let Some(from @ None) = open.last_mut() {
                    *from = Some(at);
                }
            } else if directive.starts_with("endif") {
                if let Some(Some(from)) = open.pop() {
                    found.push((from, at));
                }
            }
        }
        at += line.len();
    }
    found
}

/// Conditional directives with more than one branch, each as a range of line indexes.
pub(super) fn divided(src: &str) -> Vec<Vec<(usize, usize)>> {
    let mut found = Vec::new();
    let mut open: Vec<Vec<(usize, usize)>> = Vec::new();
    for (n, text) in src.lines().enumerate() {
        let Some(directive) = text.trim_start().strip_prefix('#') else {
            continue;
        };
        let directive = directive.trim_start();
        if directive.starts_with("if") {
            open.push(vec![(n + 1, n + 1)]);
        } else if directive.starts_with("el") || directive.starts_with("endif") {
            if let Some(last) = open.last_mut().and_then(|group| group.last_mut()) {
                last.1 = n;
            }
            if directive.starts_with("el") {
                if let Some(group) = open.last_mut() {
                    group.push((n + 1, n + 1));
                }
            } else {
                found.extend(open.pop().filter(|group| group.len() > 1));
            }
        }
    }
    found
}

/// Whether another branch of a directive around a line names the same thing or includes
/// a file. Lines count from 0.
pub(super) fn rivalled(
    lines: &[&str],
    groups: &[Vec<(usize, usize)>],
    line: usize,
    name: &str,
) -> bool {
    let word = |c: char| c != '_' && !c.is_alphanumeric();
    let names = |text: &&str| {
        let directive = text.trim_start().strip_prefix('#').map(str::trim_start);
        directive.is_some_and(|d| d.starts_with("include")) || text.split(word).any(|w| w == name)
    };
    let around = |&(from, to): &(usize, usize)| from <= line && line < to;
    groups
        .iter()
        .filter(|group| group.iter().any(around))
        .flatten()
        .filter(|branch| !around(branch))
        .any(|&(from, to)| lines[from..to].iter().any(names))
}

/// Namespaces by counting braces. Syntax errors do not close them.
pub(super) fn namespaces<'s>(src: &'s str, raw: &'s str) -> Vec<Space<'s>> {
    let mut tokens = tokens(src);
    let mut found = braces(src, &tokens).unwrap_or_else(|| {
        // Branches of a directive can repeat an opening brace.
        let hidden = alternatives(src);
        tokens.retain(|t| !hidden.iter().any(|&(from, to)| from <= t.at && t.at < to));
        braces(src, &tokens).unwrap_or_default()
    });
    found.extend(by_macros(raw));
    found.sort_by_key(|space| space.from);
    found
}

/// What lies between `X_NAMESPACE_BEGIN` and `X_NAMESPACE_END`.
fn by_macros(raw: &str) -> Vec<Space<'_>> {
    if !raw.contains("BEGIN") && !raw.contains("OPEN") {
        return Vec::new();
    }
    let tokens = tokens(raw);
    let mut found: Vec<Space<'_>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for (n, token) in tokens.iter().enumerate() {
        let alone = token.first && tokens.get(n + 1).is_none_or(|next| next.first);
        if !alone || !shouts(token.text) {
            continue;
        }
        let has = |words: &[&str]| token.text.split('_').any(|part| words.contains(&part));
        if has(&["BEGIN", "OPEN"]) {
            open.push(found.len());
            found.push(Space {
                from: token.at + token.text.len(),
                to: raw.len(),
                name: token.text,
                inline: false,
                by_macro: true,
            });
        } else if has(&["END", "CLOSE"]) {
            // Closes the innermost one with the same other words.
            let stem = |name: &str| {
                name.split('_')
                    .filter(|part| !matches!(*part, "BEGIN" | "OPEN" | "END" | "CLOSE"))
                    .collect::<Vec<_>>()
                    .join("_")
            };
            let own = stem(token.text);
            if let Some(at) = open.iter().rposition(|&n| stem(found[n].name) == own) {
                found[open[at]].to = token.at;
                open.truncate(at);
            }
        }
    }
    // Without its end, nothing tells what a macro encloses.
    found.retain(|space| space.to < raw.len());
    found
}

/// Path of the namespace that the text of a macro opens, without inline and unnamed
/// ones. None if the macro does anything else.
pub(super) fn opened(value: &str) -> Option<String> {
    if !value.contains('{') || !value.contains("namespace") {
        return None;
    }
    let text = value.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut path = String::new();
    for part in text.trim().strip_suffix('{')?.split('{') {
        let mut words = part.split_whitespace();
        let mut first = words.next()?;
        let inline = first == "inline";
        if inline {
            first = words.next()?;
        }
        if first != "namespace" {
            return None;
        }
        let name = words.next().unwrap_or_default();
        let plain = |c: char| c == '_' || c == ':' || c.is_alphanumeric();
        if words.next().is_some() || !name.chars().all(plain) {
            return None;
        }
        if !inline && !name.is_empty() {
            if !path.is_empty() {
                path.push_str("::");
            }
            path.push_str(name);
        }
    }
    Some(path)
}

/// None if the braces are unbalanced.
fn braces<'s>(src: &'s str, tokens: &[Token<'s>]) -> Option<Vec<Space<'s>>> {
    let mut found: Vec<Space<'_>> = Vec::new();
    let mut open: Vec<Option<usize>> = Vec::new();
    for (n, token) in tokens.iter().enumerate() {
        match token.text {
            "{" => {
                let mut start = n;
                while start > 0
                    && (tokens[start - 1].kind == Kind::Word
                        && tokens[start - 1].text != "namespace"
                        || tokens[start - 1].text == "::")
                {
                    start -= 1;
                }
                if start == 0 || tokens[start - 1].text != "namespace" {
                    open.push(None);
                    continue;
                }
                let name = if start == n {
                    ""
                } else {
                    &src[tokens[start].at..tokens[n - 1].at + tokens[n - 1].text.len()]
                };
                open.push(Some(found.len()));
                found.push(Space {
                    from: token.at + 1,
                    to: src.len(),
                    name,
                    inline: start > 1 && tokens[start - 2].text == "inline",
                    by_macro: false,
                });
            }
            "}" => {
                if let Some(own) = open.pop()? {
                    found[own].to = token.at;
                }
            }
            _ => {}
        }
    }
    open.is_empty().then_some(found)
}

/// Conditions such as `__has_include(<x>)`, whose arguments are no expression.
fn unreadable(src: &str, directives: &[Directive]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    for directive in directives {
        let text = &src[directive.from..directive.to];
        let rest = text[1..].trim_start();
        if !rest.starts_with("if ") && !rest.starts_with("elif ") {
            continue;
        }
        let mut open: Option<usize> = None;
        let mut depth = 0;
        for (at, c) in text.char_indices() {
            match c {
                '(' => {
                    let called = text[..at]
                        .ends_with(|c: char| c == '_' || c.is_ascii_alphanumeric())
                        && !text[..at].ends_with("defined");
                    if open.is_none() && called {
                        open = Some(at);
                        depth = 0;
                    }
                    depth += 1;
                }
                ')' => {
                    depth -= 1;
                    if let Some(from) = open.filter(|_| depth == 0) {
                        let own = &text[from..=at];
                        if own.is_ascii() && !own.contains('\n') && own.contains(['<', '"', ':']) {
                            found.push((directive.from + from, directive.from + at + 1));
                        }
                        open = None;
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// Whether a header without signs of C++ in its first part has some that C cannot have.
pub(crate) fn later_cpp(src: &str) -> bool {
    if !["namespace", "class", "template"]
        .iter()
        .any(|word| src.contains(word))
    {
        return false;
    }
    let guards = guarded(src, false);
    let mut tokens = tokens(src);
    tokens.retain(|t| !guards.iter().any(|&(from, to)| from <= t.at && t.at < to));
    let text = |at: usize| tokens.get(at).map_or("", |t| t.text);
    (0..tokens.len()).any(|at| {
        let word = tokens.get(at + 1).is_some_and(|t| t.kind == Kind::Word);
        match text(at) {
            "namespace" => word && text(at + 2) == "{",
            "class" => word && matches!(text(at + 2), "{" | ":" | ";"),
            "template" => text(at + 1) == "<",
            _ => false,
        }
    })
}

pub(crate) fn prepare<'s>(language: &str, src: &'s str) -> Cow<'s, str> {
    let cpp = language == "cpp";
    if !cpp && language != "c" {
        return src.into();
    }
    // The grammar knows a continued line only without a carriage return.
    let joined: Cow<'s, str> = if src.contains("\\\r\n") {
        src.replace("\\\r\n", " \\\n").into()
    } else {
        src.into()
    };
    let src: &str = &joined;
    let mut guards = guarded(src, cpp);
    let (mut all, mut directives) = scan(src);
    let within = |guards: &[(usize, usize)], at: usize| {
        guards.iter().any(|&(from, to)| from <= at && at < to)
    };
    all.retain(|t| !within(&guards, t.at));
    directives.retain(|d| !within(&guards, d.from));
    let odd = super::branches::awkward(src, cpp, &all, &directives);
    if !odd.is_empty() {
        let mut order = odd.clone();
        order.sort_unstable();
        let mut last = 0;
        // Merged ranges, so that every token needs one look.
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (from, to) in order {
            if from < last {
                if let Some(range) = merged.last_mut() {
                    range.1 = range.1.max(to);
                }
            } else {
                merged.push((from, to));
            }
            last = last.max(to);
        }
        let gone = |at: usize| {
            let next = merged.partition_point(|&(from, _)| from <= at);
            next > 0 && at < merged[next - 1].1
        };
        all.retain(|t| !gone(t.at));
        directives.retain(|d| !gone(d.from));
        guards.extend(odd);
    }
    let plain = unreadable(src, &directives);
    let mut reader = Reader {
        tokens: all,
        hidden: Vec::new(),
        written: Vec::new(),
    };
    reader.scan(cpp);
    let written = reader.written;
    let mut hidden = reader.hidden;
    hidden.extend(guards);
    if hidden.is_empty() && written.is_empty() && plain.is_empty() {
        return joined;
    }
    let mut bytes = src.as_bytes().to_vec();
    for (from, to) in hidden {
        for b in &mut bytes[from..to] {
            if !matches!(b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
    }
    for (from, to) in plain {
        bytes[from..to].fill(b'_');
    }
    for (at, text) in written {
        bytes[at..at + text.len()].copy_from_slice(text.as_bytes());
    }
    match String::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => joined,
    }
}

#[cfg(test)]
mod tests {
    use super::prepare;

    fn shown(language: &str, src: &str) -> String {
        let result = prepare(language, src);
        assert_eq!(result.len(), src.len());
        result.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn export_macros_are_hidden() {
        let cases = [
            (
                "class LIB_API Shape : public Base {};",
                "class Shape : public Base {};",
            ),
            (
                "struct LIB_API(1) Shape final {};",
                "struct Shape final {};",
            ),
            ("LIB_API int area(int x);", "int area(int x);"),
            ("LIB_API Shape *first;", "Shape *first;"),
            ("LIB_API HANDLER on_close;", "HANDLER on_close;"),
            (
                "static LIB_INLINE Shape *next(void) {}",
                "static Shape *next(void) {}",
            ),
            ("int LIB_CALL area(int x);", "int area(int x);"),
            ("LIB_API int (area)(int x);", "int (area)(int x);"),
            ("void f() LOCKS_HELD(m_) { g(); }", "void f() { g(); }"),
            (
                "struct S { int x GUARDED_BY(m_); };",
                "struct S { int x ; };",
            ),
            (
                "typedef long (LIB_CALL *next_t)(int);",
                "typedef long ( *next_t)(int);",
            ),
        ];
        for (src, expected) in cases {
            assert_eq!(shown("cpp", src), expected);
        }
    }

    #[test]
    fn more_macros_in_front_of_and_behind_declarations() {
        let cases = [
            (
                "API bool operator==(A a, A b);",
                "bool operator==(A a, A b);",
            ),
            ("API int a, b;", "int a, b;"),
            ("API const T x = 1;", "const T x = 1;"),
            ("struct S { API ~S(); };", "struct S { ~S(); };"),
            ("API S::S(int a) : b(a) {}", "S::S(int a) : b(a) {}"),
            (
                "struct S { S() NOTHROWS : a(1) {} };",
                "struct S { S() : a(1) {} };",
            ),
            (
                "struct S { T* const a GUARDED_BY(m); };",
                "struct S { T* const a ; };",
            ),
            (
                "inline V128 V128_LOAD(int x) { }",
                "inline V128 V128_LOAD(int x) { }",
            ),
            ("TEST_CASE(\"adds\") { run(); }", "TEST_CASE( ) { run(); }"),
            (
                "void f() {\n SECTION(\"a\") { g(); } }",
                "void f() { if (\"a\") { g(); } }",
            ),
            ("DEFINE_FLAG(size, const char*, \"\"); int x;", "int x;"),
            (
                "DEFINE_TEST(\"a\", run()); int x;",
                "DEFINE_TEST(\"a\", run()); int x;",
            ),
            (
                "void f() { print(\"%\" PRId64 \"\\n\", x); }",
                "void f() { print(\"%\" \"\\n\", x); }",
            ),
            ("void f() { *flush(s) = 0; }", "void f() { *flush(s) = 0; }"),
        ];
        for (src, expected) in cases {
            assert_eq!(shown("cpp", src), expected);
        }
    }

    #[test]
    fn a_continued_line_keeps_its_length() {
        let src = "#define A(x) \\\r\n  x\r\nint b;\r\n";
        let expected = "#define A(x)  \\\n  x\r\nint b;\r\n";
        assert_eq!(prepare("cpp", src), expected);
    }

    #[test]
    fn a_directive_in_an_expression_leaves_one_branch() {
        let src = "int f() {\n  return a(1,\n#ifdef _WIN32\n    2\n#else\n    3\n#endif\n  );\n}\n";
        assert_eq!(shown("cpp", src), "int f() { return a(1, 3 ); }");
        // One around whole statements stays.
        let src = "int f() {\n#ifdef _WIN32\n  a();\n#endif\n}\n";
        assert_eq!(prepare("cpp", src), src);
    }

    #[test]
    fn types_and_calls_in_capitals_stay() {
        for src in [
            "HANDLE open_file(int x);",
            "class FILE_LIST items;",
            "HANDLE const file;",
            "HANDLE file;",
            "int f() { return LIMIT; }",
            "void f() { CHECK(x); CHECK_EQ(a, b); }",
            "TEST(Suite, Name) { run(); }",
            "int x = LIMIT;",
            "#define LIB_API int f(int x);\nint y;",
        ] {
            let expected = src.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(shown("cpp", src), expected);
        }
    }

    #[test]
    fn pure_methods_get_a_body_and_guards_go() {
        assert_eq!(
            shown("cpp", "struct S { virtual int f() const = 0; };"),
            "struct S { virtual int f() const { } };"
        );
        let guard = "#ifdef __cplusplus\nextern \"C\" {\n#endif\nint f(void);\n";
        assert_eq!(shown("c", guard), "#ifdef __cplusplus #endif int f(void);");
    }
}
