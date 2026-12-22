// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The grammar cannot read some common Kotlin, and then often loses the whole class
//! around it. This rewrites such places to equal code that it can read. Everything
//! keeps its byte offset. Texts are read from the original.

use std::ops::Range;

/// Words, numbers, and single characters of the code. Text of strings and comments is
/// left out, but code in string templates is not. Also the closing braces outside of
/// strings.
fn tokens(src: &str) -> (Vec<Range<usize>>, Vec<usize>) {
    let bytes = src.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let find = |from: usize, end: &str| src[from..].find(end).map(|n| from + n);
    let (mut tokens, mut braces) = (Vec::new(), Vec::new());
    // Open strings, by their quotes and the depth of brackets in their template.
    let mut strings: Vec<(&str, usize)> = Vec::new();
    let mut inside = false;
    let mut at = 0;
    while at < bytes.len() {
        if inside {
            let quotes = strings.last().unwrap().0;
            if bytes[at..].starts_with(quotes.as_bytes()) {
                at += quotes.len();
                // `""""` ends with a quote that is text.
                while quotes.len() == 3 && bytes.get(at) == Some(&b'"') {
                    at += 1;
                }
                strings.pop();
                inside = false;
            } else if bytes[at..].starts_with(b"${") {
                at += 2;
                inside = false;
            } else if quotes.len() == 1 && bytes[at] == b'\n' {
                // Not a valid string.
                strings.pop();
                inside = false;
            } else {
                at += if bytes[at] == b'\\' && quotes.len() == 1 {
                    2
                } else {
                    1
                };
            }
            continue;
        }
        let start = at;
        let rest = &bytes[at..];
        at += 1;
        if rest.starts_with(b"//") {
            at = find(start, "\n").unwrap_or(bytes.len());
        } else if rest.starts_with(b"/*") {
            let mut depth = 1;
            at = start + 2;
            while depth > 0 && at < bytes.len() {
                let step = match &bytes[at..] {
                    [b'/', b'*', ..] => 1,
                    [b'*', b'/', ..] => -1,
                    _ => 0,
                };
                depth += step;
                at += if step == 0 { 1 } else { 2 };
            }
        } else if rest[0] == b'"' {
            let quotes = if rest.starts_with(b"\"\"\"") {
                "\"\"\""
            } else {
                "\""
            };
            tokens.push(start..start + quotes.len());
            at = start + quotes.len();
            strings.push((quotes, 0));
            inside = true;
        } else if rest[0] == b'\'' {
            let text = 1 + usize::from(rest.get(1) == Some(&b'\\'));
            let end = rest.iter().skip(text + 1).position(|b| *b == b'\'');
            at = end.map_or(at, |end| start + text + 1 + end + 1);
            tokens.push(start..at);
        } else if rest[0] == b'`' {
            at = find(at, "`").map_or(at, |end| end + 1);
            tokens.push(start..at);
        } else if word(rest[0]) {
            while bytes.get(at).is_some_and(|b| word(*b)) {
                at += 1;
            }
            tokens.push(start..at);
        } else if !rest[0].is_ascii_whitespace() {
            if let Some((_, depth)) = strings.last_mut() {
                match rest[0] {
                    b'{' => *depth += 1,
                    b'}' if *depth == 0 => {
                        inside = true;
                        continue;
                    }
                    b'}' => *depth -= 1,
                    _ => {}
                }
            } else if rest[0] == b'}' {
                braces.push(start);
            }
            tokens.push(start..at);
        }
    }
    (tokens, braces)
}

pub(in crate::resolve) fn mend(src: &str) -> String {
    let (tokens, braces) = tokens(src);
    let mut out = src.as_bytes().to_vec();
    let text = |at: usize| tokens.get(at).map_or("", |t| &src[t.clone()]);
    let mut blanks: Vec<Range<usize>> = Vec::new();
    // Joins a token to the one before.
    let join = |at: usize| {
        let gap = tokens[at - 1].end..tokens[at].start;
        src[gap.clone()].trim().is_empty().then_some(gap)
    };
    let starts = |at: usize| src[tokens[at - 1].end..tokens[at].start].contains('\n');
    // The token after a bracketed part.
    let after = |mut at: usize, open: &str, close: &str| {
        let mut depth = 0;
        loop {
            depth += usize::from(text(at) == open);
            // Not the end of `->`.
            let ends = text(at) == close && !(close == ">" && text(at - 1) == "-");
            depth -= usize::from(ends && depth > 0);
            at += 1;
            if depth == 0 || at >= tokens.len() {
                return at;
            }
        }
    };
    let mut at = 0;
    while at < tokens.len() {
        let here = at;
        at += 1;
        match text(here) {
            // `where T : A` and the range `a..<b`.
            "where" if text(here + 2) == ":" => blanks.extend(join(here)),
            "<" if here > 1 && text(here - 1) == "." && text(here - 2) == "." => {
                blanks.push(tokens[here].clone());
            }
            // Modifiers that are used as names.
            "annotation" | "data" | "enum" | "infix" | "inline" | "inner" | "open" | "operator"
            | "external" | "sealed" | "suspend" | "value"
                if matches!(text(here + 1), "." | "?" | "=" | "[" | ")" | ",") =>
            {
                out[tokens[here].start] = b'x';
            }
            // `a, ->`
            "," if text(here + 1) == "-" && text(here + 2) == ">" => {
                blanks.push(tokens[here].clone());
            }
            // `A<*>::b`
            "<" if [1, 2, 3, 4].map(|n| text(here + n)) == ["*", ">", ":", ":"] => {
                blanks.push(tokens[here].start..tokens[here + 2].end);
            }
            // `in` at the start of a line, also as the start of a name, does not go on
            // with the line before.
            word if word.starts_with("in") && here > 0 && starts(here) => {
                let known = ["infix", "init", "inline", "inner", "interface", "internal"];
                if word == "in" && !matches!(text(here - 1), "(" | "<" | "," | "{") {
                    out[tokens[here].start - 1] = b';';
                } else if word != "in" && !known.contains(&word) {
                    out[tokens[here].start] = b'x';
                }
            }
            word if word.starts_with("0b") => out[tokens[here].clone()].fill(b'1'),
            // Function type `A.B.() -> C`, which reads as `A_B.() -> C`.
            "." if text(here + 1) == "(" => {
                let mut last = here;
                if last > 0 && text(last - 1) == ">" {
                    last = (0..last)
                        .rev()
                        .find(|&n| after(n, "<", ">") == here)
                        .unwrap_or(0);
                }
                while last > 3 && text(last - 2) == "." {
                    last -= 2;
                    out[tokens[last].start] = b'_';
                }
            }
            "as" if here > 0 => blanks.extend(join(here)),
            "fun" if text(here + 1) == "interface" => blanks.push(tokens[here].clone()),
            "class" | "interface" | "object"
                if here == 0 || !matches!(text(here - 1), ":" | ".") =>
            {
                let mut next = here + 1;
                if !matches!(text(next), ":" | "{") {
                    next += 1;
                }
                if text(next) == "<" {
                    next = after(next, "<", ">");
                }
                // Modifiers and annotations of the primary constructor.
                let start = next;
                while next < tokens.len() {
                    match text(next) {
                        "@" => next += 2,
                        "private" | "protected" | "internal" | "public" => next += 1,
                        "." => next += 2,
                        "(" if next > start => next = after(next, "(", ")"),
                        _ => break,
                    }
                }
                if text(next) != "constructor" {
                    next = start;
                } else {
                    blanks.extend((start..=next).filter_map(join));
                    next += 1;
                }
                if text(next) == "(" {
                    next = after(next, "(", ")");
                }
                // The value of a delegation may not be next to the body.
                let mut by = None;
                while text(here) != "interface" && next < tokens.len() {
                    match text(next) {
                        "(" => next = after(next, "(", ")") - 1,
                        "<" => next = after(next, "<", ">") - 1,
                        "by" => by = Some(next),
                        "," => by = None,
                        ":" | "." | "?" | "@" => {}
                        "{" => {
                            if let Some(by) = by {
                                blanks.push(tokens[by].start..tokens[next].start);
                            }
                            break;
                        }
                        // Another declaration follows.
                        _ if !matches!(text(next - 1), ":" | "." | "," | "by" | "@") => break,
                        _ => {}
                    }
                    next += 1;
                }
                at = here + 1;
            }
            _ => {}
        }
    }
    for range in blanks {
        out[range].fill(b' ');
    }
    // The last declaration of a body has to end with a line break.
    for brace in braces.into_iter().filter(|b| src[..*b].ends_with(' ')) {
        out[brace - 1] = b'\n';
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_owned())
}
