// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tokens of Lean 4. A program can add its own tokens, so anything unknown is a symbol
//! of one character and never an error.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A name with its dots, such as `Nat.succ`.
    Name,
    /// A name that is quoted with two backticks. The compiler resolves it.
    Quoted,
    Symbol,
    /// A number, text or character.
    Literal,
    /// `/-- ... -/`
    Doc,
}

#[derive(Clone, Copy, Debug)]
pub struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
    /// From 0.
    pub row: usize,
    /// In UTF-16 units.
    pub column: usize,
    /// First on its line.
    pub first: bool,
}

/// Longer symbols first.
const SYMBOLS: [&str; 33] = [
    "<|>", "<;>", "<$>", "<*>", ">>=", "|||", "&&&", "|>.", "...", "<|", "|>", "||", "&&", "=>",
    ":=", "<-", "->", "::", "..", "//", "==", "!=", "<=", ">=", "++", "@[", "#[", "|-", "<*", "*>",
    "$[", "^^", "∃!",
];

pub fn letter(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '_')
        || !c.is_ascii()
            && matches!(u32::from(c),
                0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x17f
                | 0x370..=0x39f | 0x3a1 | 0x3a4..=0x3ba | 0x3bc..=0x3ff
                | 0x1f00..=0x1ffe | 0x2100..=0x214f | 0x1d49c..=0x1d59f)
}

pub fn rest(c: char) -> bool {
    letter(c)
        || matches!(c, '0'..='9' | '\'' | '!' | '?')
        || matches!(u32::from(c), 0x2080..=0x2089 | 0x2090..=0x209c | 0x1d62..=0x1d6a | 0x2c7c)
}

/// `rest` for ASCII.
const REST: [bool; 128] = {
    let mut all = [false; 128];
    let mut at = 0;
    while at < 128 {
        let b = at as u8;
        all[at] = b.is_ascii_alphanumeric() || matches!(b, b'_' | b'\'' | b'!' | b'?');
        at += 1;
    }
    all
};

/// Length of the part of a name at the start of a text.
fn part(text: &str) -> usize {
    let mut at = 0;
    loop {
        at += (text.as_bytes()[at..].iter())
            .take_while(|b| REST.get(usize::from(**b)) == Some(&true))
            .count();
        match text[at..].chars().next() {
            Some(c) if !c.is_ascii() && rest(c) => at += c.len_utf8(),
            _ => return at,
        }
    }
}

struct Lexer<'a> {
    source: &'a str,
    at: usize,
    row: usize,
    /// Where the column was last counted.
    known: (usize, usize),
    first: bool,
    out: Vec<Token<'a>>,
}

impl<'a> Lexer<'a> {
    fn left(&self) -> &'a str {
        &self.source[self.at..]
    }

    fn peek(&self) -> Option<char> {
        self.left().chars().next()
    }

    /// Go over text without tokens.
    fn skip(&mut self, len: usize) {
        let text = &self.source[self.at..self.at + len];
        if let Some(last) = text.rfind('\n') {
            self.row += text.matches('\n').count();
            self.known = (self.at + last + 1, 0);
            self.first = true;
        }
        self.at += len;
    }

    fn push(&mut self, kind: Kind, len: usize) {
        let start = self.at;
        let between = &self.source[self.known.0..start];
        let units = if between.is_ascii() {
            between.len()
        } else {
            between.encode_utf16().count()
        };
        self.known = (start, self.known.1 + units);
        self.out.push(Token {
            kind,
            text: &self.source[start..start + len],
            start,
            end: start + len,
            row: self.row,
            column: self.known.1,
            first: self.first,
        });
        // Only these can go over several lines.
        match kind {
            Kind::Doc | Kind::Literal => self.skip(len),
            Kind::Name | Kind::Quoted | Kind::Symbol => self.at += len,
        }
        self.first = false;
    }

    /// Length of a name with dots, or 0.
    fn name(text: &str) -> usize {
        let mut len = 0;
        loop {
            let part = &text[len..];
            let own = match part.chars().next() {
                Some('«') => match part.find('»') {
                    Some(end) if !part[..end].contains('\n') => end + '»'.len_utf8(),
                    _ => 0,
                },
                Some(c) if letter(c) => self::part(part),
                _ => 0,
            };
            if own == 0 {
                // `a.` keeps its dot for what follows.
                return len.saturating_sub(usize::from(len > 0));
            }
            len += own;
            if !text[len..].starts_with('.') {
                return len;
            }
            len += 1;
        }
    }

    fn comment(text: &str) -> usize {
        let mut depth = 0;
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            match &bytes[at..(at + 2).min(bytes.len())] {
                b"/-" => {
                    depth += 1;
                    at += 2;
                }
                b"-/" => {
                    depth -= 1;
                    at += 2;
                    if depth == 0 {
                        return at;
                    }
                }
                _ => at += 1,
            }
        }
        text.len()
    }

    /// Whether `{x}` in a text at this place is code.
    fn interpolated(&self) -> bool {
        self.out.iter().rev().take(4).enumerate().any(|(i, t)| {
            t.kind == Kind::Name
                && t.row == self.row
                && (i == 0 && t.end == self.at && t.text.ends_with('!')
                    || t.text.starts_with("throwError")
                    || t.text.starts_with("log")
                    || t.text.starts_with("trace")
                    || matches!(t.text, "panic!" | "println!" | "dbg_trace"))
        })
    }

    /// Length of the text up to its end, or up to the next `{` with code.
    fn text(text: &str, code: bool) -> (usize, bool) {
        let mut escaped = false;
        for (at, c) in text.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return (at + 1, false),
                '{' if code => return (at + 1, true),
                _ => {}
            }
        }
        (text.len(), false)
    }

    fn character(text: &str) -> usize {
        let mut chars = text.char_indices().skip(1);
        match chars.next() {
            Some((_, '\\')) => {
                let end = text[2..].char_indices().skip(1).take(10);
                end.into_iter()
                    .find(|(_, c)| *c == '\'')
                    .map_or(1, |(at, _)| at + 3)
            }
            Some((_, c)) if c != '\'' => match chars.next() {
                Some((at, '\'')) => at + 1,
                _ => 1,
            },
            _ => 1,
        }
    }

    fn run(mut self) -> Vec<Token<'a>> {
        // Brackets inside of the code in a text, innermost last.
        let mut codes: Vec<usize> = Vec::new();
        while let Some(c) = self.peek() {
            let left = self.left();
            if c.is_whitespace() || c == '\u{FEFF}' {
                let len = left.find(|c: char| !c.is_whitespace() && c != '\u{FEFF}');
                self.skip(len.unwrap_or(left.len()));
            } else if left.starts_with("--") {
                self.at += left.find('\n').unwrap_or(left.len());
            } else if left.starts_with("/-") {
                let len = Self::comment(left);
                if left.starts_with("/--") && !left.starts_with("/--/") {
                    self.push(Kind::Doc, len);
                } else {
                    let first = self.first;
                    let row = self.row;
                    self.skip(len);
                    self.first = first || self.row > row;
                }
            } else if left.starts_with("r\"") || left.starts_with("r#") {
                let hashes = left[1..].bytes().take_while(|b| *b == b'#').count();
                if left[1 + hashes..].starts_with('"') {
                    let close = format!("\"{}", "#".repeat(hashes));
                    let from = hashes + 2;
                    let len = left[from..]
                        .find(&close)
                        .map_or(left.len(), |at| from + at + close.len());
                    self.push(Kind::Literal, len);
                } else {
                    self.push(Kind::Name, 1);
                }
            } else if c == '"' {
                let (len, code) = Self::text(&left[1..], self.interpolated());
                self.push(Kind::Literal, len + 1);
                if code {
                    codes.push(0);
                }
            } else if !codes.is_empty() && matches!(c, '{' | '}') {
                let open = codes.last_mut().expect("not empty");
                if c == '{' {
                    *open += 1;
                } else if *open > 0 {
                    *open -= 1;
                } else {
                    let (len, code) = Self::text(&left[1..], true);
                    self.push(Kind::Literal, len + 1);
                    if !code {
                        codes.pop();
                    }
                    continue;
                }
                self.push(Kind::Symbol, 1);
            } else if c == '\'' {
                self.push(Kind::Literal, Self::character(left));
            } else if c.is_ascii_digit() {
                let len = left.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                self.push(Kind::Literal, len.unwrap_or(left.len()));
            } else if c == '`' {
                let ticks = left.bytes().take_while(|b| *b == b'`').count();
                match Self::name(&left[ticks..]) {
                    0 => self.push(Kind::Symbol, ticks),
                    len if ticks == 2 => {
                        self.push(Kind::Symbol, 2);
                        self.push(Kind::Quoted, len);
                    }
                    len => self.push(Kind::Literal, ticks + len),
                }
            } else if let len @ 1.. = Self::name(left) {
                self.push(
                    if &left[..len] == "_" {
                        Kind::Symbol
                    } else {
                        Kind::Name
                    },
                    len,
                );
            } else {
                // None of them goes on with one of these.
                let next = left.as_bytes().get(1);
                let alone = next.is_none_or(|b| b.is_ascii_alphanumeric() || *b == b' ');
                let mut longer = SYMBOLS.iter().filter(|_| !alone);
                let len = longer.find(|s| left.starts_with(**s));
                self.push(Kind::Symbol, len.map_or(c.len_utf8(), |s| s.len()));
            }
        }
        self.out
    }
}

/// The parts of a file that are Lean, with the row that each starts in. After `#doc (T) "x" =>`
/// of Verso the rest of a file is text, with Lean between lines of backticks.
fn parts(source: &str) -> Vec<(usize, usize, usize)> {
    if !source.contains("#doc ") {
        return vec![(0, source.len(), 0)];
    }
    let mut parts = Vec::new();
    let mut start = Some((0, 0));
    let (mut text, mut at) = (false, 0);
    for (row, line) in source.split_inclusive('\n').enumerate() {
        let next = at + line.len();
        if !text && line.starts_with("#doc ") && line.trim_end().ends_with("=>") {
            text = true;
            parts.extend(start.take().map(|(from, row)| (from, next, row)));
        } else if let Some(word) = line.trim_start().strip_prefix("```").filter(|_| text) {
            match start.take() {
                Some((from, row)) => parts.push((from, at, row)),
                None if word.split_whitespace().next() == Some("lean") => {
                    start = Some((next, row + 1))
                }
                None => {}
            }
        }
        at = next;
    }
    parts.extend(start.map(|(from, row)| (from, source.len(), row)));
    parts
}

pub fn tokens(source: &str) -> Vec<Token<'_>> {
    let read = |(from, to, row)| {
        Lexer {
            source: &source[..to],
            at: from,
            row,
            known: (from, 0),
            first: true,
            out: Vec::with_capacity((to - from) / 6),
        }
        .run()
    };
    match parts(source)[..] {
        [all] => read(all),
        ref parts => parts.iter().copied().flat_map(read).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str) -> Vec<&str> {
        tokens(source).iter().map(|t| t.text).collect()
    }

    #[test]
    fn names_symbols_and_comments() {
        assert_eq!(
            texts("Nat.succ' x.1 .foo «a b».c h.trans? /- a /- b -/ -/ λ ``Foo.bar `x -- c"),
            [
                "Nat.succ'",
                "x",
                ".",
                "1",
                ".",
                "foo",
                "«a b».c",
                "h.trans?",
                "λ",
                "``",
                "Foo.bar",
                "`x"
            ]
        );
        assert_eq!(
            texts("a:=b|>.c 'x' x' '\\n' 𝔸"),
            ["a", ":=", "b", "|>.", "c", "'x'", "x'", "'\\n'", "𝔸"]
        );
    }

    #[test]
    fn parts_of_names_end_where_a_character_cannot_follow() {
        for c in (0..=0x1_ffff).filter_map(char::from_u32) {
            let text = format!("a{c}b");
            assert_eq!(part(&text), if rest(c) { text.len() } else { 1 }, "{c:?}");
        }
        for symbol in SYMBOLS {
            assert_eq!(texts(&format!("({symbol} x"))[1], symbol);
        }
    }

    #[test]
    fn code_in_texts_and_places() {
        assert_eq!(
            texts("s!\"a {f \"}\" {x}} b\" \"{y}\""),
            ["s!", "\"a {", "f", "\"}\"", "{", "x", "}", "} b\"", "\"{y}\""]
        );
        let found = tokens("𝔸 b\n  \"x\ny\" c");
        let at = |i: usize| (found[i].row, found[i].column, found[i].first);
        assert_eq!(
            [at(1), at(2), at(3)],
            [(0, 3, false), (1, 2, true), (2, 3, false)]
        );
    }

    #[test]
    fn unfinished_sources_end() {
        for source in [
            "/-", "\"", "'", "`", "«", "r#\"", "s!\"{", "a.", "'\\", "\"\\",
        ] {
            tokens(source);
        }
    }
}
