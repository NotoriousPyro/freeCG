// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The grammar cannot read some newer Dart, and then often loses the whole file. This
//! rewrites such places to code that it can read. Everything keeps its byte offset.
//!
//! - `.name` of the expected type becomes ` name`.
//! - `?value` in a collection becomes ` value`.
//! - `set` as the name of a variable becomes `seT`.
//! - `abstract final int x;` loses `abstract`.
//! - `factory(..)`, `new(..)` and `new name(..)` in the class become `factorY(..)`,
//!   `neW(..)` and `name(..)`. The extractor knows the first two as unnamed constructors.

use std::borrow::Cow;
use std::ops::Range;

/// Words, strings and single characters of the code, without comments. Code in string
/// templates is part of the list.
fn tokens(src: &str) -> Vec<Range<usize>> {
    let bytes = src.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || b >= 0x80;
    let mut tokens: Vec<Range<usize>> = Vec::new();
    // Open strings: their quotes, whether they are raw, and the depth of braces in a template.
    let mut strings: Vec<(&str, bool, usize)> = Vec::new();
    let mut inside = false;
    let mut at = 0;
    while at < bytes.len() {
        let rest = &src.as_bytes()[at..];
        if let Some((quotes, raw, _)) = strings.last().copied().filter(|_| inside) {
            if rest.starts_with(quotes.as_bytes()) {
                tokens.push(at..at + quotes.len());
                at += quotes.len();
                strings.pop();
                inside = false;
            } else if !raw && rest.starts_with(b"${") {
                at += 2;
                inside = false;
            } else if quotes.len() == 1 && rest[0] == b'\n' {
                // Not a valid string.
                strings.pop();
                inside = false;
            } else {
                at += 1 + usize::from(!raw && rest[0] == b'\\');
            }
            continue;
        }
        let start = at;
        at += 1;
        if rest.starts_with(b"//") {
            at = src[start..].find('\n').map_or(bytes.len(), |n| start + n);
        } else if rest.starts_with(b"/*") {
            let mut depth = 1;
            at = start + 2;
            while depth > 0 && at < bytes.len() {
                let (step, length) = match &bytes[at..] {
                    [b'/', b'*', ..] => (1, 2),
                    [b'*', b'/', ..] => (-1, 2),
                    _ => (0, 1),
                };
                depth += step;
                at += length;
            }
        } else if matches!(rest[0], b'"' | b'\'') {
            let quotes = ["\"\"\"", "'''", "\"", "'"];
            let quotes = quotes.into_iter().find(|q| rest.starts_with(q.as_bytes()));
            let quotes = quotes.unwrap_or("'");
            let raw = tokens
                .last()
                .is_some_and(|t| t.end == start && &src[t.clone()] == "r");
            tokens.push(start..start + quotes.len());
            at = start + quotes.len();
            strings.push((quotes, raw, 0));
            inside = true;
        } else if word(rest[0]) {
            at = start + rest.iter().take_while(|b| word(**b)).count();
            tokens.push(start..at);
        } else if !rest[0].is_ascii_whitespace() {
            if let Some((_, _, depth)) = strings.last_mut() {
                match rest[0] {
                    b'{' => *depth += 1,
                    b'}' if *depth == 0 => {
                        inside = true;
                        continue;
                    }
                    b'}' => *depth -= 1,
                    _ => {}
                }
            }
            tokens.push(start..at);
        }
    }
    tokens
}

pub(crate) fn mend(src: &str) -> Cow<'_, str> {
    let tokens = tokens(src);
    let text = |at: usize| tokens.get(at).map_or("", |t| &src[t.clone()]);
    let name =
        |at: usize| text(at).starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '$'));
    let joined = |at: usize| {
        tokens
            .get(at + 1)
            .is_some_and(|t| t.start == tokens[at].end)
    };
    let mut changes: Vec<(Range<usize>, &str)> = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        let before = if at == 0 { "" } else { text(at - 1) };
        let next = text(at + 1);
        // Where an expression starts.
        let starts = matches!(
            before,
            "(" | "[" | "{" | "," | ":" | "=" | "&" | "|" | "return" | "case" | "else" | "in"
        ) || before == "?" && tokens[at - 1].end < token.start
            || before == "?" && at > 1 && text(at - 2) == "?"
            || before == ">" && at > 1 && text(at - 2) == "=" && joined(at - 2);
        match text(at) {
            "." if name(at + 1) && joined(at) && starts => {
                changes.push((token.clone(), " "));
                if next == "new" {
                    changes.push((tokens[at + 1].clone(), "neW"));
                }
            }
            "?" if name(at + 1)
                && joined(at)
                && (matches!(before, "[" | "{" | ",")
                    || before == ":" && token.start > tokens[at - 1].end) =>
            {
                changes.push((token.clone(), " "));
            }
            "set" if before != "get" && !name(at + 1) && !matches!(next, "" | "(" | "\"" | "'") => {
                changes.push((token.clone(), "seT"));
            }
            "abstract"
                if next == "final" && !matches!(text(at + 2), "class" | "mixin" | "base") =>
            {
                changes.push((token.clone(), "        "));
            }
            "factory" if next == "(" && matches!(before, "" | "{" | "}" | ";" | "const") => {
                changes.push((token.clone(), "factorY"));
            }
            "new" if matches!(before, "{" | "}" | ";" | "const") => {
                // `new` in front of a call is an expression, which starts with a type.
                let declares =
                    before == "const" && at > 1 && matches!(text(at - 2), "{" | "}" | ";");
                if declares && next == "(" {
                    changes.push((tokens[at - 1].clone(), "     "));
                    changes.push((token.clone(), "neW"));
                } else if declares && name(at + 1) && text(at + 2) == "(" {
                    changes.push((tokens[at - 1].clone(), "     "));
                    changes.push((token.clone(), "   "));
                }
            }
            _ => {}
        }
    }
    if changes.is_empty() {
        return src.into();
    }
    let mut out = src.to_owned();
    for (range, text) in changes {
        out.replace_range(range, text);
    }
    out.into()
}

#[cfg(test)]
mod tests {
    use super::mend;

    #[test]
    fn new_forms_get_readable() {
        for (source, shown) in [
            (
                "f(.a, x: .b(1), y: c ?? .d);",
                "f( a, x:  b(1), y: c ??  d);",
            ),
            ("x = a == .b ? .c : .d;", "x = a ==  b ?  c :  d;"),
            ("f(x) => .a;", "f(x) =>  a;"),
            ("var a = .new(1);", "var a =  neW(1);"),
            ("[?a, {'b': ?c.d}]", "[ a, {'b':  c.d}]"),
            ("var s = '${f(.a)} .b';", "var s = '${f( a)} .b';"),
            ("a.map((set) => set.x);", "a.map((seT) => seT.x);"),
            ("abstract final int a;", "         final int a;"),
            (
                "class A { factory(int a) {} }",
                "class A { factorY(int a) {} }",
            ),
            (
                "class A { const new _(this.a); }",
                "class A {           _(this.a); }",
            ),
        ] {
            assert_eq!(mend(source), shown, "{source}");
        }
    }

    #[test]
    fn other_code_stays() {
        for source in [
            "a.b; a?.b; a!.b; a..b()..c; [...a, ...?b]; f().g; 'x'.y; x[0].y; {}.z;",
            "a\n    .b()\n    .c();",
            "List<int>.filled(1, 2); a ? b : c; int? a; f(int? a, B? b);",
            "class A { set a(int b) {} factory A.b() => A(); int get set => 1; }",
            "abstract final class A {} // .a\n/* (.b) */",
            "f(r'${.a}');",
        ] {
            assert_eq!(mend(source), source);
        }
    }
}
