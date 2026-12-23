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
/// strings, and the dollar signs that start no template of `$$".."`.
fn tokens(src: &str) -> (Vec<Range<usize>>, Vec<usize>, Vec<usize>) {
    let bytes = src.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let find = |from: usize, end: &str| src[from..].find(end).map(|n| from + n);
    let (mut tokens, mut braces, mut dollars) = (Vec::new(), Vec::new(), Vec::new());
    // Open strings, by their quotes, the depth of brackets in their template and the
    // dollar signs that start one.
    let mut strings: Vec<(&str, usize, usize)> = Vec::new();
    let mut inside = false;
    let mut at = 0;
    while at < bytes.len() {
        if inside {
            let (quotes, _, count) = *strings.last().unwrap();
            let run = bytes[at..].iter().take_while(|b| **b == b'$').count();
            if count > 1 && run > 0 {
                let name = bytes.get(at + run).is_some_and(|b| word(*b) || *b == b'{');
                let keep = usize::from(run >= count && name);
                dollars.extend(at..at + run - keep);
                at += run - keep;
                if keep == 0 {
                    continue;
                }
            }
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
            let count = bytes[..start].iter().rev().take_while(|b| **b == b'$');
            let count = count.count();
            if count > 1 {
                dollars.extend(start - count..start);
                tokens.truncate(tokens.len() - count);
            }
            tokens.push(start..start + quotes.len());
            at = start + quotes.len();
            strings.push((quotes, 0, count));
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
            if let Some((_, depth, _)) = strings.last_mut() {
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
    (tokens, braces, dollars)
}

pub(crate) fn mend(src: &str) -> String {
    let (tokens, braces, dollars) = tokens(src);
    let mut out = src.as_bytes().to_vec();
    for at in dollars {
        out[at] = b' ';
    }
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
    let name = |at: usize| text(at).starts_with(|c: char| c.is_alphabetic() || "_`".contains(c));
    // Whether a declaration starts, possibly after modifiers and annotations.
    let declares = |mut at: usize| loop {
        match text(at) {
            "fun" | "val" | "var" | "class" | "interface" => return true,
            "@" => {
                at += 2;
                while text(at) == "." {
                    at += 2;
                }
                if text(at) == "(" {
                    at = after(at, "(", ")");
                }
            }
            "private" | "protected" | "internal" | "public" | "override" | "inline" | "suspend"
            | "operator" | "infix" | "open" | "abstract" | "final" | "tailrec" | "external"
            | "actual" | "expect" => at += 1,
            _ => return false,
        }
    };
    // Whether a value is given to a member of a call.
    let assigns = |at: usize| {
        let joined = |a: usize| tokens[a].end == tokens[a + 1].start;
        let mut last = at;
        if at == 0 || text(at + 1) == "=" && joined(at) {
            return false;
        }
        if joined(at - 1) && !name(at - 1) {
            if !matches!(text(at - 1), "+" | "-" | "*" | "/" | "%") {
                return false;
            }
            last -= 1;
        }
        let mut members = false;
        while last > 2 && name(last - 1) && text(last - 2) == "." {
            last -= 2;
            members = true;
            while last > 1 && matches!(text(last - 1), "?" | "!") {
                last -= 1;
            }
        }
        members && matches!(text(last - 1), ")" | "}")
    };
    // Whether an `if` is the guard of a branch of `when`.
    let guards = |at: usize| {
        let mut next = at + 1;
        while next < tokens.len() {
            let goes_on = matches!(text(next), "&" | "|" | "." | "?");
            match text(next) {
                "-" if text(next + 1) == ">" => return true,
                "{" | "}" | ")" | "]" | ";" | "," | "else" | "return" => return false,
                _ if starts(next) && !goes_on && !matches!(text(next - 1), "&" | "|") => {
                    return false;
                }
                "(" => next = after(next, "(", ")"),
                "[" => next = after(next, "[", "]"),
                _ => next += 1,
            }
        }
        false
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
                if matches!(text(here + 1), "." | "?" | "=" | "[" | ")" | "," | "-")
                    || text(here + 1) == "(" && text(here) != "suspend" =>
            {
                out[tokens[here].start] = b'x';
            }
            // `context(name: Type)` before a declaration.
            "context" if text(here + 1) == "(" && declares(after(here + 1, "(", ")")) => {
                let end = after(here + 1, "(", ")");
                if (here + 2..end).any(|n| text(n) == ":") {
                    blanks.push(tokens[here].start..tokens[end - 1].end);
                }
            }
            // `call().name = value`, of which both sides are read as they are.
            "=" if assigns(here) => {
                let compound = matches!(text(here - 1), "+" | "-" | "*" | "/" | "%");
                out[tokens[here].start] = if compound { b' ' } else { b';' };
            }
            // Another branch of `when` does not go on with the one before.
            "else" | "(" if here > 0 && starts(here) => {
                let next = match text(here) {
                    "(" => after(here, "(", ")"),
                    _ => here + 1,
                };
                let last = text(here - 1);
                let ends = last.ends_with(|c: char| c.is_alphanumeric() || "_\"'`)]}".contains(c));
                if ends && text(next) == "-" && text(next + 1) == ">" {
                    out[tokens[here].start - 1] = b';';
                }
            }
            // `is A if condition ->`
            "if" if guards(here) => {
                if here > 0 && text(here - 1) == "else" {
                    blanks.push(tokens[here - 1].start..tokens[here].end);
                } else {
                    out[tokens[here].start] = b',';
                    out[tokens[here].start + 1] = b' ';
                }
            }
            // `!isEmpty` as a branch of `when`, which reads as `!is Empty`.
            "!" if here > 0 && starts(here) => {
                let word = text(here + 1);
                if word.len() > 2 && (word.starts_with("is") || word.starts_with("in")) {
                    out[tokens[here + 1].start] = b'x';
                }
            }
            // The delegate of a property on its own line.
            "by" if here > 0
                && starts(here)
                && name(here + 1)
                && !matches!(text(here - 1), "{" | "}" | ";") =>
            {
                blanks.extend(join(here));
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
