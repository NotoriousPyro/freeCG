// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Tokens of the C languages, to find macros before parsing.

#[derive(Clone, Copy, PartialEq)]
pub(in crate::resolve) enum Kind {
    Word,
    Mark,
    /// Literals and numbers.
    Other,
}

pub(in crate::resolve) struct Token<'s> {
    pub at: usize,
    pub text: &'s str,
    pub kind: Kind,
    /// First token of its line.
    pub first: bool,
}

/// A preprocessor directive with its continuation lines, without the last newline.
pub(in crate::resolve) struct Directive {
    pub from: usize,
    pub to: usize,
}

/// Tokens outside comments and directives.
pub(in crate::resolve) fn tokens(src: &str) -> Vec<Token<'_>> {
    scan(src).0
}

/// Tokens outside comments and directives, and the directives.
pub(in crate::resolve) fn scan(src: &str) -> (Vec<Token<'_>>, Vec<Directive>) {
    let bytes = src.as_bytes();
    let mut found = Vec::new();
    let mut directives = Vec::new();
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
                directives.push(Directive {
                    from: start,
                    to: at,
                });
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
    (found, directives)
}

/// A name in capitals, as macros usually have.
pub(in crate::resolve) fn shouts(text: &str) -> bool {
    text.len() > 2
        && text.bytes().any(|b| b.is_ascii_uppercase())
        && text
            .bytes()
            .all(|b| b == b'_' || b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// Words that can stand before a macro without being a type.
pub(in crate::resolve) fn statement(text: &str) -> bool {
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
