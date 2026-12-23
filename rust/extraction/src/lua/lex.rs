// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tokens of Lua 5.1 to 5.4, LuaJIT and Luau.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Name,
    Number,
    Text,
    /// A piece of `` `a{b}c` `` in front of, between or behind the code in it.
    Open,
    Middle,
    Close,
    Sign,
    End,
}

#[derive(Clone, Copy)]
pub(super) struct Token {
    pub kind: Kind,
    pub start: usize,
    pub end: usize,
}

pub(super) struct Comment {
    pub start: usize,
    pub end: usize,
    /// The token behind it.
    pub next: usize,
}

/// Longest first. `<<` and `>>` stay apart, because they can close type arguments.
const SIGNS: [&str; 21] = [
    "//=", "..=", "...", "//", "..", "==", "~=", "!=", "<=", ">=", "::", "->", "+=", "-=", "*=",
    "/=", "%=", "^=", "&&", "||", "=>",
];

/// The end of `[[..]]` or `[=[..]=]` that starts here.
fn long(bytes: &[u8], at: usize) -> Option<usize> {
    let level = bytes[at + 1..].iter().take_while(|b| **b == b'=').count();
    let open = at + 1 + level;
    if bytes[at] != b'[' || bytes.get(open) != Some(&b'[') {
        return None;
    }
    let mut close = vec![b'='; level + 2];
    close[0] = b']';
    close[level + 1] = b']';
    let rest = &bytes[open + 1..];
    let found = rest.windows(close.len()).position(|w| w == close);
    Some(found.map_or(bytes.len(), |n| open + 1 + n + close.len()))
}

/// The end of a quoted text, or `None` if it does not end on its line.
fn quoted(bytes: &[u8], at: usize) -> Option<usize> {
    let mut next = at + 1;
    while let Some(byte) = bytes.get(next) {
        match byte {
            b'\\' if bytes.get(next + 1) == Some(&b'z') => {
                next += 2;
                while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                    next += 1;
                }
                continue;
            }
            b'\\' if bytes.get(next + 1) == Some(&b'\r') => next += 1,
            b'\\' => {}
            b'\n' => return None,
            byte if *byte == bytes[at] => return Some(next + 1),
            _ => {
                next += 1;
                continue;
            }
        }
        next += 2;
    }
    None
}

/// The end of a piece of an interpolated text, and whether code follows.
fn piece(bytes: &[u8], mut at: usize) -> (usize, bool) {
    while let Some(byte) = bytes.get(at) {
        match byte {
            b'\\' => at += 1,
            b'`' => return (at + 1, false),
            b'{' => return (at + 1, true),
            _ => {}
        }
        at += 1;
    }
    (bytes.len(), false)
}

fn number(bytes: &[u8], mut at: usize) -> usize {
    let hex = matches!(bytes.get(at + 1), Some(b'x' | b'X')) && bytes[at] == b'0';
    while let Some(byte) = bytes.get(at) {
        let power = if hex { b"pP" } else { b"eE" };
        if power.contains(byte) && matches!(bytes.get(at + 1), Some(b'+' | b'-')) {
            at += 1;
        } else if !(byte.is_ascii_alphanumeric()
            || *byte == b'_'
            || *byte == b'.' && bytes.get(at + 1) != Some(&b'.'))
        {
            break;
        }
        at += 1;
    }
    at
}

/// Tokens with an `End` at the end, comments, and whether all could be read.
pub(super) fn lex(source: &str) -> (Vec<Token>, Vec<Comment>, bool) {
    let bytes = source.as_bytes();
    let (mut tokens, mut comments, mut clean) = (Vec::new(), Vec::new(), true);
    // Braces that are open in each interpolated text around.
    let mut texts: Vec<usize> = Vec::new();
    let mut at = if source.starts_with('\u{feff}') { 3 } else { 0 };
    if bytes[at..].starts_with(b"#") {
        at = source[at..].find('\n').map_or(bytes.len(), |n| at + n);
    }
    while let Some(byte) = bytes.get(at) {
        let start = at;
        if byte.is_ascii_whitespace() {
            at += 1;
            continue;
        }
        if bytes[at..].starts_with(b"--") {
            let block = bytes.get(at + 2) == Some(&b'[');
            at = block
                .then(|| long(bytes, at + 2))
                .flatten()
                .unwrap_or_else(|| {
                    let line = source[start..].find('\n');
                    line.map_or(bytes.len(), |n| start + n)
                });
            comments.push(Comment {
                start,
                end: at,
                next: tokens.len(),
            });
            continue;
        }
        let kind = match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' | 128.. => {
                while bytes
                    .get(at)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b >= 128)
                {
                    at += 1;
                }
                Kind::Name
            }
            b'0'..=b'9' => {
                at = number(bytes, at);
                Kind::Number
            }
            b'.' if bytes.get(at + 1).is_some_and(u8::is_ascii_digit) => {
                at = number(bytes, at);
                Kind::Number
            }
            b'"' | b'\'' => {
                at = quoted(bytes, at).unwrap_or_else(|| {
                    clean = false;
                    let line = source[start..].find('\n');
                    line.map_or(bytes.len(), |n| start + n)
                });
                Kind::Text
            }
            b'[' if long(bytes, at).is_some() => {
                at = long(bytes, at).unwrap_or(bytes.len());
                Kind::Text
            }
            b'`' => {
                let (end, code) = piece(bytes, at + 1);
                at = end;
                if code {
                    texts.push(0);
                    Kind::Open
                } else {
                    Kind::Text
                }
            }
            b'}' if texts.last() == Some(&0) => {
                let (end, code) = piece(bytes, at + 1);
                at = end;
                if code {
                    Kind::Middle
                } else {
                    texts.pop();
                    Kind::Close
                }
            }
            _ => {
                if let Some(open) = texts.last_mut() {
                    *open += usize::from(*byte == b'{');
                    *open -= usize::from(*byte == b'}');
                }
                let sign = SIGNS.iter().find(|s| bytes[at..].starts_with(s.as_bytes()));
                at += sign.map_or(1, |s| s.len());
                Kind::Sign
            }
        };
        tokens.push(Token {
            kind,
            start,
            end: at,
        });
    }
    tokens.push(Token {
        kind: Kind::End,
        start: bytes.len(),
        end: bytes.len(),
    });
    (tokens, comments, clean)
}
