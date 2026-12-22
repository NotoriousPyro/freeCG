// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Hide macros that the grammar cannot parse without a preprocessor.
//!
//! `class API Name {` parses as a function, and `API int f(void);` loses its name.
//! The reference blanks such macros before parsing (src/extraction/languages/c-cpp.ts).
//! This does the same for the common shapes by looking at tokens. Every macro is
//! replaced by spaces of equal length, so all positions stay valid.

use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Mark,
    /// Literals and numbers.
    Other,
}

struct Token<'s> {
    at: usize,
    text: &'s str,
    kind: Kind,
    /// First token of its line.
    first: bool,
}

/// Tokens outside comments and directives.
fn tokens(src: &str) -> Vec<Token<'_>> {
    let bytes = src.as_bytes();
    let mut found = Vec::new();
    let (mut at, mut first) = (0, true);
    while at < bytes.len() {
        let start = at;
        let rest = &src[at..];
        let kind = match bytes[at] {
            b'\n' => {
                at += 1;
                first = true;
                continue;
            }
            b if b.is_ascii_whitespace() => {
                at += 1;
                continue;
            }
            b'#' if first => {
                // A directive with its continuation lines.
                while let Some(end) = src[at..].find('\n') {
                    let line = src[at..at + end].trim_end_matches('\r');
                    at += end;
                    if !line.ends_with('\\') {
                        break;
                    }
                    at += 1;
                }
                if at == start || !src[at..].starts_with('\n') {
                    at = bytes.len();
                }
                continue;
            }
            b'/' if rest.starts_with("//") => {
                at += rest.find('\n').unwrap_or(rest.len());
                continue;
            }
            b'/' if rest.starts_with("/*") => {
                at += rest.find("*/").map_or(rest.len(), |i| i + 2);
                continue;
            }
            b'"' | b'\'' => {
                let raw = bytes[at] == b'"'
                    && found.last().is_some_and(|t: &Token| {
                        t.at + t.text.len() == at && t.text.ends_with('R')
                    });
                let end = if raw {
                    let delimiter = rest[1..].split('(').next().unwrap_or_default();
                    let close = format!("){delimiter}\"");
                    rest.find(&close).map(|i| i + close.len())
                } else {
                    let mut end = at + 1;
                    while end < bytes.len() && bytes[end] != bytes[at] && bytes[end] != b'\n' {
                        end += 1 + usize::from(bytes[end] == b'\\');
                    }
                    Some((end + 1).min(bytes.len()) - at)
                };
                at += end.unwrap_or(rest.len());
                while !src.is_char_boundary(at) {
                    at += 1;
                }
                Kind::Other
            }
            b if b == b'_' || b.is_ascii_alphabetic() || b >= 0x80 => {
                at += rest
                    .find(|c: char| c != '_' && !c.is_alphanumeric())
                    .unwrap_or(rest.len())
                    .max(rest.chars().next().map_or(1, char::len_utf8));
                Kind::Word
            }
            b if b.is_ascii_digit() => {
                at += rest
                    .find(|c: char| c != '_' && c != '.' && !c.is_alphanumeric())
                    .unwrap_or(rest.len());
                Kind::Other
            }
            _ => {
                at += if ["::", "->", "&&"].iter().any(|t| rest.starts_with(t)) {
                    2
                } else {
                    1
                };
                Kind::Mark
            }
        };
        found.push(Token {
            at: start,
            text: &src[start..at],
            kind,
            first: std::mem::take(&mut first),
        });
    }
    found
}

/// A name in capitals, as macros usually have.
fn shouts(text: &str) -> bool {
    text.len() > 2
        && text.bytes().any(|b| b.is_ascii_uppercase())
        && text
            .bytes()
            .all(|b| b == b'_' || b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn qualifier(text: &str) -> bool {
    matches!(
        text,
        "const" | "override" | "final" | "noexcept" | "volatile" | "&" | "&&"
    )
}

/// Words that can stand before a macro without being a type.
fn statement(text: &str) -> bool {
    matches!(
        text,
        "return"
            | "case"
            | "goto"
            | "else"
            | "new"
            | "delete"
            | "throw"
            | "typedef"
            | "using"
            | "namespace"
            | "do"
            | "sizeof"
            | "struct"
            | "class"
            | "enum"
            | "union"
            | "typename"
            | "public"
            | "private"
            | "protected"
            | "operator"
            | "define"
    )
}

struct Reader<'s> {
    tokens: Vec<Token<'s>>,
    /// Byte ranges to blank.
    hidden: Vec<(usize, usize)>,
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

    /// `type name(` or `type *name(` or `type Class::name(` starts here.
    fn declares(&self, mut at: usize) -> bool {
        let mut words = 0;
        while at < self.tokens.len() {
            match self.text(at) {
                "(" => {
                    // `int (name)(void)` too.
                    return words > 1
                        || words == 1
                            && self.word(at + 1)
                            && self.text(at + 2) == ")"
                            && self.text(at + 3) == "(";
                }
                "*" | "&" if words > 0 => {}
                "::" => words -= i32::from(words > 0),
                "<" => {
                    let limit = at + 40;
                    let mut depth = 0;
                    while at < limit {
                        match self.text(at) {
                            "<" => depth += 1,
                            ">" => depth -= 1,
                            "" | ";" | "{" => return false,
                            _ => {}
                        }
                        if depth == 0 {
                            break;
                        }
                        at += 1;
                    }
                }
                text if self.word(at) && !statement(text) => words += 1,
                "struct" | "enum" | "union" | "class" => {}
                _ => return false,
            }
            at += 1;
        }
        false
    }

    /// `Type name;` or `Type *name;` starts here.
    fn variable(&self, mut at: usize) -> bool {
        let mut words = 0;
        while self.word(at) && !statement(self.text(at)) {
            if words == 0 && qualifier(self.text(at)) {
                return false;
            }
            words += 1;
            at += 1;
        }
        if self.text(at) == "*" {
            return words > 0 && self.word(at + 1) && self.text(at + 2) == ";";
        }
        words > 1 && self.text(at) == ";"
    }

    /// Whether a declaration or statement can start here.
    fn starts(&self, at: usize) -> bool {
        at == 0
            || matches!(self.text(at - 1), ";" | "}" | "{" | ":" | ">")
            || matches!(
                self.text(at - 1),
                "static" | "extern" | "inline" | "virtual" | "explicit" | "constexpr" | "friend"
            )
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

    fn scan(&mut self, cpp: bool) {
        // Open brackets, to tell declarations from arguments.
        let mut depth = Vec::new();
        let mut at = 0;
        while at < self.tokens.len() {
            let text = self.text(at).to_owned();
            let next = self.text(at + 1).to_owned();
            match text.as_str() {
                "(" | "{" | "[" => depth.push(at),
                ")" | "}" | "]" => {
                    depth.pop();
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
            if cpp && text == "=" && next == "0" && self.text(at + 2) == ";" {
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
            if !shouts(&text) || !braces || next == "::" {
                if !cpp && self.iterates(at, &depth) {
                    let end = self.after(at + 1);
                    self.hide(at, end);
                    at = end;
                    continue;
                }
                at += 1;
                continue;
            }
            let call = next == "(";
            let end = if call { self.after(at + 1) } else { at + 1 };
            let previous = if at == 0 { "" } else { self.text(at - 1) };
            let typed = at > 0
                && (self.word(at - 1) && !statement(previous)
                    || matches!(previous, "*" | ">" | "&"));
            // `API int name(`. `HANDLE name(` has a type in capitals.
            let leads = self.starts(at) && (self.declares(end) || !call && self.variable(end));
            // `int API name(` and `int API (name)(`.
            let between = !call && typed && self.word(at + 1) && self.text(at + 2) == "(";
            // `f(int) NOTHROW {` and `int x GUARDED_BY(lock);`
            let trails = {
                let mut back = at;
                while back > 0 && (qualifier(self.text(back - 1)) || self.trailing(back - 1)) {
                    back -= 1;
                }
                let head = if back == 0 { "" } else { self.text(back - 1) };
                let named = back > 1
                    && self.word(back - 1)
                    && (self.word(back - 2) || matches!(self.text(back - 2), "*" | "&" | ">"))
                    && !statement(self.text(back - 2));
                let follows = self.text(end);
                (head == ")" || call && (named || head == "]"))
                    && (matches!(follows, ";" | "{" | "=") || qualifier(follows) || shouts(follows))
            };
            // A macro alone on its line, such as Q_OBJECT.
            let alone = (cpp || call)
                && self.tokens[at].first
                && self.starts(at)
                && self.tokens.get(end).is_some_and(|t| t.first)
                && (self.word(end) || matches!(self.text(end), "}" | "~"));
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
            let zero = self.tokens[at + 1].at;
            // Marked by empty ranges, see `prepare`.
            self.hidden.push((self.tokens[at].at, self.tokens[at].at));
            self.hidden.push((zero, zero));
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
                    .split_whitespace()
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

/// Namespaces by counting braces. Syntax errors do not close them.
pub(super) fn namespaces(src: &str) -> Vec<Space<'_>> {
    let mut tokens = tokens(src);
    braces(src, &tokens).unwrap_or_else(|| {
        // Branches of a directive can repeat an opening brace.
        let hidden = alternatives(src);
        tokens.retain(|t| !hidden.iter().any(|&(from, to)| from <= t.at && t.at < to));
        braces(src, &tokens).unwrap_or_default()
    })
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

pub(crate) fn prepare<'s>(language: &str, src: &'s str) -> Cow<'s, str> {
    let cpp = language == "cpp";
    if !cpp && language != "c" {
        return src.into();
    }
    let guards = guarded(src, cpp);
    let mut reader = Reader {
        tokens: tokens(src),
        hidden: Vec::new(),
    };
    reader
        .tokens
        .retain(|t| !guards.iter().any(|&(from, to)| from <= t.at && t.at < to));
    reader.scan(cpp);
    reader.hidden.extend(guards);
    if reader.hidden.is_empty() {
        return src.into();
    }
    let mut bytes = src.as_bytes().to_vec();
    for (from, to) in reader.hidden {
        match bytes.get(from) {
            Some(b'=') if from == to => bytes[from] = b'{',
            Some(_) if from == to => bytes[from] = b'}',
            _ => {
                for b in &mut bytes[from..to] {
                    if !matches!(b, b'\n' | b'\r') {
                        *b = b' ';
                    }
                }
            }
        }
    }
    String::from_utf8(bytes).map_or(src.into(), Cow::Owned)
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
