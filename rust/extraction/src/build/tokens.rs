// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tokens of Groovy, Kotlin and TOML, as far as build scripts need them.

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 64;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Word,
    /// The bytes between the quotes, and whether it has a part that is computed.
    Text(usize, usize, bool),
    Open(u8),
    Close,
    Sign(u8),
    Line,
}

#[derive(Clone, Copy, Debug)]
pub struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
    /// The place of the other bracket.
    pub pair: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Syntax {
    Groovy,
    Kotlin,
    Toml,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    syntax: Syntax,
}

impl Lexer<'_> {
    fn has(&self, at: usize, text: &[u8]) -> bool {
        self.bytes.get(at..).is_some_and(|b| b.starts_with(text))
    }

    /// The end of a comment that starts here.
    fn comment(&self, at: usize) -> Option<usize> {
        let line = || {
            let rest = self.bytes[at..].iter().position(|b| *b == b'\n');
            rest.map_or(self.bytes.len(), |n| at + n)
        };
        if self.syntax == Syntax::Toml {
            return self.has(at, b"#").then(line);
        }
        if self.has(at, b"//") || at == 0 && self.has(at, b"#!") {
            return Some(line());
        }
        if !self.has(at, b"/*") {
            return None;
        }
        // Those of Kotlin nest.
        let (mut depth, mut at) = (1, at + 2);
        while at < self.bytes.len() {
            if self.has(at, b"*/") {
                at += 2;
                depth -= 1;
                if depth == 0 {
                    break;
                }
            } else if self.syntax == Syntax::Kotlin && self.has(at, b"/*") {
                at += 2;
                depth += 1;
            } else {
                at += 1;
            }
        }
        Some(at.min(self.bytes.len()))
    }

    /// The end of `{...}` in a text.
    fn computed(&self, mut at: usize, depth: usize) -> usize {
        let mut open = 0;
        while let Some(&b) = self.bytes.get(at) {
            match b {
                b'{' => open += 1,
                b'}' => {
                    open -= 1;
                    if open == 0 {
                        return at + 1;
                    }
                }
                b'"' | b'\'' if depth < DEPTH => {
                    at = self.text(at, depth + 1).map_or(at + 1, |t| t.1);
                    continue;
                }
                _ => (),
            }
            at += 1;
        }
        at
    }

    /// A text that starts here: its kind and its end.
    fn text(&self, start: usize, depth: usize) -> Option<(Kind, usize)> {
        let quote = self.bytes[start];
        let slashy = quote == b'/' || quote == b'$';
        if slashy && self.syntax != Syntax::Groovy {
            return None;
        }
        let three = [quote; 3];
        let long = !slashy && self.has(start, &three);
        let (open, close): (usize, &[u8]) = match quote {
            b'$' if self.has(start, b"$/") => (2, b"/$"),
            b'$' => return None,
            _ if long => (3, &three),
            _ => (1, &three[..1]),
        };
        // A text in three quotes of Kotlin and a literal one of TOML have no escapes.
        let raw = long && self.syntax == Syntax::Kotlin
            || quote == b'\'' && self.syntax == Syntax::Toml
            || quote == b'$';
        let fills = quote != b'\'' && self.syntax != Syntax::Toml;
        let (mut at, mut open_text) = (start + open, false);
        loop {
            let b = *self.bytes.get(at)?;
            if self.has(at, close) {
                let mut end = at;
                // More than three quotes: the first ones belong to the text.
                while long && self.bytes.get(end + 3) == Some(&quote) {
                    end += 1;
                }
                return Some((Kind::Text(start + open, end, open_text), end + close.len()));
            }
            let next = self.bytes.get(at + 1).copied().unwrap_or_default();
            if b == b'\\' && !raw {
                // An escape other than of a quote is not worth reading.
                at += 2;
            } else if b == b'$' && fills && next == b'{' {
                open_text = true;
                at = self.computed(at + 1, depth);
            } else {
                open_text |= b == b'$' && fills && (next.is_ascii_alphabetic() || next == b'_');
                if b == b'\n' && !long && quote != b'$' {
                    return None;
                }
                at += 1;
            }
        }
    }

    /// Whether `/` can start a text after a token.
    fn operand(last: Option<&Token>, bytes: &[u8]) -> bool {
        match last.map(|t| t.kind) {
            None | Some(Kind::Open(_) | Kind::Line) => true,
            Some(Kind::Sign(b)) => b != b'.',
            Some(Kind::Word) => last.is_some_and(|t| {
                matches!(
                    &bytes[t.start..t.end],
                    b"return" | b"in" | b"case" | b"assert"
                )
            }),
            _ => false,
        }
    }

    fn tokens(&self) -> Vec<Token> {
        let bytes = self.bytes;
        let word = |b: u8| {
            b.is_ascii_alphanumeric()
                || b == b'_'
                || b == b'$'
                || b >= 0x80
                || b == b'-' && self.syntax == Syntax::Toml
        };
        let mut out: Vec<Token> = Vec::new();
        let mut open: Vec<usize> = Vec::new();
        let mut at = usize::from(bytes.starts_with(b"\xEF\xBB\xBF")) * 3;
        while let Some(&b) = bytes.get(at) {
            let start = at;
            if let Some(end) = self.comment(at) {
                at = end;
                continue;
            }
            let mut pair = usize::MAX;
            let kind = match b {
                b'\n' => Kind::Line,
                b' ' | b'\t' | b'\r' | b'\x0c' => {
                    at += 1;
                    continue;
                }
                // The line goes on.
                b'\\' if self.has(at + 1, b"\n") || self.has(at + 1, b"\r\n") => {
                    at += if bytes[at + 1] == b'\n' { 2 } else { 3 };
                    continue;
                }
                b'"' | b'\'' | b'/' | b'$'
                    if !matches!(b, b'/' | b'$') || Self::operand(out.last(), bytes) =>
                {
                    match self.text(at, 0) {
                        Some((kind, end)) => {
                            at = end - 1;
                            kind
                        }
                        None => Kind::Sign(b),
                    }
                }
                b'`' => {
                    let rest = bytes[at + 1..]
                        .iter()
                        .position(|b| *b == b'`' || *b == b'\n');
                    match rest.filter(|n| bytes[at + 1 + n] == b'`') {
                        Some(n) => {
                            at += n + 1;
                            Kind::Word
                        }
                        None => Kind::Sign(b),
                    }
                }
                b'(' | b'[' | b'{' => {
                    open.push(out.len());
                    Kind::Open(b)
                }
                b')' | b']' | b'}' => {
                    let own = match b {
                        b')' => b'(',
                        b']' => b'[',
                        _ => b'{',
                    };
                    // A bracket that is missing its other half ends with the outer one.
                    let known = open.iter().rposition(|o| out[*o].kind == Kind::Open(own));
                    match known {
                        Some(known) => {
                            for lost in open.drain(known..).rev() {
                                out[lost].pair = out.len();
                                pair = lost;
                            }
                            Kind::Close
                        }
                        None => Kind::Sign(b),
                    }
                }
                _ if word(b) => {
                    while bytes.get(at + 1).is_some_and(|b| word(*b)) {
                        at += 1;
                    }
                    Kind::Word
                }
                _ => Kind::Sign(b),
            };
            at += 1;
            out.push(Token {
                kind,
                start,
                end: at,
                pair,
            });
        }
        for lost in open {
            out[lost].pair = out.len();
        }
        out
    }
}

pub fn read(source: &str, syntax: Syntax) -> Vec<Token> {
    let bytes = source.as_bytes();
    Lexer { bytes, syntax }.tokens()
}
