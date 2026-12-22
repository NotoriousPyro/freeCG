// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Go bare function calls within one file or one package directory.
//!
//! The kernel also emits a bare name for `a.b().F()`, `x[0].F()` and
//! `self.F()`, and has no nodes for parameters or locals. `annotate` records
//! the source facts needed to reject both, so unannotated files never resolve.

use serde_json::{json, Value};

/// Matches `GO_BUILT_INS` in src/resolution/index.ts. The reference resolver
/// filters these even when the package declares the same name.
const BUILT_INS: &[&str] = &[
    "make",
    "new",
    "len",
    "cap",
    "append",
    "copy",
    "delete",
    "close",
    "panic",
    "recover",
    "print",
    "println",
    "complex",
    "real",
    "imag",
    "error",
    "nil",
    "true",
    "false",
    "iota",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "string",
    "bool",
    "byte",
    "rune",
    "any",
];

#[derive(Clone, Copy)]
struct Token<'s> {
    text: &'s str,
    line: u64,
    /// UTF-16 units, as in decoded sites.
    column: u64,
}

fn word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn ident(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c == '_' || c.is_alphabetic())
        && text.chars().all(word)
}

/// Comments and literals cannot introduce calls or bindings. Newlines remain
/// as tokens because they separate grouped declarations.
fn tokens(source: &str) -> Vec<Token<'_>> {
    let mut result = Vec::new();
    let (mut at, mut line, mut column) = (0, 1, 0);
    while let Some(first) = source[at..].chars().next() {
        let rest = &source[at..];
        let (length, keep) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), false)
        } else if let Some(body) = rest.strip_prefix("/*") {
            (body.find("*/").map_or(rest.len(), |n| n + 4), false)
        } else if matches!(first, '"' | '\'' | '`') {
            let mut escaped = false;
            let end = rest.char_indices().skip(1).find(|&(_, c)| {
                let closes = c == first && !escaped;
                escaped = first != '`' && c == '\\' && !escaped;
                closes
            });
            // Keep a placeholder so a literal still separates its neighbors.
            (end.map_or(rest.len(), |(n, _)| n + 1), true)
        } else if word(first) {
            (rest.find(|c| !word(c)).unwrap_or(rest.len()), true)
        } else if rest.starts_with(":=") {
            (2, true)
        } else {
            (first.len_utf8(), first == '\n' || !first.is_whitespace())
        };
        let text = &rest[..length];
        if keep {
            result.push(Token { text, line, column });
        }
        for c in text.chars() {
            if c == '\n' {
                // A multiline comment terminates a line, like a newline.
                if !keep {
                    result.push(Token {
                        text: "\n",
                        line,
                        column,
                    });
                }
                line += 1;
                column = 0;
            } else {
                column += c.len_utf16() as u64;
            }
        }
        at += length;
    }
    result
}

fn text<'s>(tokens: &[Token<'s>], i: usize) -> &'s str {
    tokens.get(i).map_or("", |t| t.text)
}

fn skip_newlines(tokens: &[Token<'_>], mut i: usize) -> usize {
    while text(tokens, i) == "\n" {
        i += 1;
    }
    i
}

/// Collect `a, b, c` starting at `i`.
fn name_list<'s>(tokens: &[Token<'s>], mut i: usize, names: &mut Vec<&'s str>) {
    while ident(text(tokens, i)) {
        names.push(text(tokens, i));
        if text(tokens, i + 1) != "," {
            break;
        }
        i = skip_newlines(tokens, i + 2);
    }
}

/// Take the first word of every entry of a bracketed list, returning the index
/// after it. For unnamed parameters this records type names, which is harmless.
/// `lines` also starts an entry at each newline or semicolon.
fn entries<'s>(tokens: &[Token<'s>], open: usize, lines: bool, names: &mut Vec<&'s str>) -> usize {
    let (mut depth, mut start, mut i) = (0usize, false, open);
    while i < tokens.len() {
        let current = tokens[i].text;
        if start && current != "\n" {
            if ident(current) {
                names.push(current);
            }
            start = false;
        }
        match current {
            "(" | "[" | "{" => {
                depth += 1;
                start |= depth == 1;
            }
            ")" | "]" | "}" => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            "," if depth == 1 => start = true,
            "\n" | ";" if depth == 1 && lines => start = true,
            _ => {}
        }
        i += 1;
    }
    i
}

/// Store package clause, bare call positions and locally bound names. Shadow
/// ranges cover the enclosing top-level declaration, which favors no edge.
pub(crate) fn annotate(file: &mut Value, source: &str) {
    let tokens = tokens(source);
    let package = tokens
        .iter()
        .position(|t| t.text != "\n")
        .filter(|&i| tokens[i].text == "package")
        .map(|i| text(&tokens, i + 1))
        .filter(|name| ident(name));
    let Some(package) = package else {
        return;
    };
    let mut calls = Vec::new();
    let mut bound = Vec::new();
    let mut spans = vec![1u64];
    let mut depth = 0usize;
    for (i, token) in tokens.iter().enumerate() {
        let previous = tokens[..i]
            .iter()
            .rev()
            .find(|t| t.text != "\n")
            .map_or("", |t| t.text);
        let starts_line = i == 0 || matches!(tokens[i - 1].text, "\n" | ";");
        if depth == 0
            && starts_line
            && matches!(token.text, "func" | "var" | "const" | "type" | "import")
        {
            spans.push(token.line);
        }
        let mut names = Vec::new();
        match token.text {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "func" => {
                // Receiver, name, type parameters, parameters and results.
                let mut next = i + 1;
                loop {
                    if matches!(text(&tokens, next), "(" | "[") {
                        next = entries(&tokens, next, false, &mut names);
                    } else if ident(text(&tokens, next)) {
                        next += 1;
                    } else {
                        break;
                    }
                }
            }
            // Package-level declarations are graph nodes, not local shadows.
            "var" | "const" | "type" if depth > 0 => {
                if text(&tokens, i + 1) == "(" {
                    // Commas also start an entry, covering `a, b T`.
                    entries(&tokens, i + 1, true, &mut names);
                } else {
                    name_list(&tokens, i + 1, &mut names);
                }
            }
            ":=" => {
                let mut j = i;
                while j > 0 && ident(tokens[j - 1].text) {
                    names.push(tokens[j - 1].text);
                    j -= 1;
                    if j == 0 || tokens[j - 1].text != "," {
                        break;
                    }
                    j -= 1;
                    while j > 0 && tokens[j - 1].text == "\n" {
                        j -= 1;
                    }
                }
            }
            name if ident(name)
                && text(&tokens, i + 1) == "("
                && !matches!(previous, "." | "func") =>
            {
                calls.push(json!([token.line, token.column, name]));
            }
            _ => {}
        }
        bound.extend(names.into_iter().map(|name| (name, spans.len() - 1)));
    }
    bound.sort_unstable();
    bound.dedup();
    let bound: Vec<_> = bound
        .into_iter()
        .map(|(name, span)| {
            // Two declarations can share a line.
            let end = spans
                .get(span + 1)
                .map_or(u64::MAX, |next| (next - 1).max(spans[span]));
            json!([name, spans[span], end])
        })
        .collect();
    file["go"] = json!({"package":package, "calls":calls, "bound":bound});
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

// Build one lookup per snapshot. Calls inspect only same-name candidates.
type Candidates<'a> = Vec<(&'a str, &'a Value, &'a Value)>;
#[derive(Default)]
pub(super) struct Index<'a>(pub(super) std::collections::BTreeMap<&'a str, Candidates<'a>>);

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a super::Files) -> Self {
        let mut index = Self::default();
        for (path, file) in files.iter().filter(|(p, _)| p.ends_with(".go")) {
            for node in super::nodes(file).filter(|n| n["kind"] != "import") {
                if let Some(name) = node["name"].as_str() {
                    index
                        .0
                        .entry(name)
                        .or_default()
                        .push((path.as_str(), file, node));
                }
            }
        }
        index
    }
}

pub(super) fn resolve<'a>(
    index: &Index<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<super::Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    // `init` cannot be called and `_` cannot be referenced.
    if site["referenceKind"] != "calls" || matches!(name, "init" | "_") || BUILT_INS.contains(&name)
    {
        return None;
    }
    let line = site["line"].as_u64()?;
    let column = site["column"].as_u64()?;
    let package = file["go"]["package"].as_str()?;
    // Dotted and re-encoded chain names never appear in this list.
    if !file["go"]["calls"]
        .as_array()?
        .iter()
        .any(|c| c[0] == line && c[1] == column && c[2] == name)
    {
        return None;
    }
    if file["go"]["bound"].as_array()?.iter().any(|b| {
        b[0] == name
            && b[1].as_u64().is_some_and(|start| start <= line)
            && b[2].as_u64().is_some_and(|end| end >= line)
    }) {
        return None;
    }
    let pool = index.0.get(name)?;
    let test = path.ends_with("_test.go");
    let mut candidates = pool.iter().copied().filter(|(other, candidate, node)| {
        node["kind"] == "function"
            && node["qualifiedName"] == name
            && directory(other) == directory(path)
            && (test || !other.ends_with("_test.go"))
            && candidate["go"]["package"] == package
    });
    let mut local = candidates.clone().filter(|(other, _, _)| *other == path);
    let node = if let Some((_, _, n)) = local.next() {
        local.next().is_none().then_some(n)?
    } else {
        let (_, _, n) = candidates.next()?;
        candidates.next().is_none().then_some(n)?
    };
    let only = pool.len() == 1;
    let confidence = if only {
        0.9
    } else if directory(path).contains('/') {
        0.7
    } else {
        0.4
    };
    Some(super::Hit {
        node,
        strategy: "exact-match",
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One top-level function node per name, plus annotated source.
    fn file(source: &str, names: &[&str]) -> Value {
        let nodes: Vec<_> = names
            .iter()
            .map(|n| {
                json!({"id":n, "kind":"function", "language":"go", "name":n, "qualifiedName":n})
            })
            .collect();
        let mut file = json!({"nodes":nodes});
        annotate(&mut file, source);
        file
    }

    fn call(name: &str, line: u64, column: u64) -> Value {
        json!({"referenceKind":"calls", "referenceName":name, "line":line, "column":column})
    }

    fn target<'a>(files: &'a super::super::Files, path: &str, site: &Value) -> Option<&'a str> {
        resolve(&Index::new(files), path, &files[path], site).and_then(|h| h.node["id"].as_str())
    }

    const CALLER: &str = "// Doc.\npackage p\nfunc caller() {\n\thelper()\n}\n";

    fn package_files(entries: &[(&str, &str, &[&str])]) -> super::super::Files {
        entries
            .iter()
            .map(|(path, source, names)| (path.to_string(), file(source, names)))
            .collect()
    }

    #[test]
    fn same_file_wins_over_another_declaration() {
        let files = package_files(&[
            ("a/b/use.go", CALLER, &["helper"]),
            ("a/b/variant.go", "package p\n", &["helper"]),
        ]);
        let hit = resolve(
            &Index::new(&files),
            "a/b/use.go",
            &files["a/b/use.go"],
            &call("helper", 4, 1),
        );
        let hit = hit.unwrap();
        assert!(std::ptr::eq(hit.node, &files["a/b/use.go"]["nodes"][0]));
        assert_eq!(hit.confidence, 0.7);
    }

    #[test]
    fn cross_file_requires_one_target_in_the_same_directory_and_package() {
        let site = call("helper", 4, 1);
        let mut files = package_files(&[
            ("d/use.go", CALLER, &[]),
            ("d/lib.go", "package p\n", &["helper"]),
            ("d/ext_test.go", "package p_test\n", &["helper"]),
            ("d/own_test.go", "package p\n", &["helper"]),
            ("d/sub/lib.go", "package p\n", &["helper"]),
            ("other/lib.go", "package p\n", &["helper"]),
        ]);
        assert_eq!(target(&files, "d/use.go", &site), Some("helper"));
        files.insert("d/two.go".into(), file("package p\n", &["helper"]));
        assert_eq!(target(&files, "d/use.go", &site), None);
        files.remove("d/two.go");
        files.insert("d/lib.go".into(), file("package q\n", &["helper"]));
        assert_eq!(target(&files, "d/use.go", &site), None);
    }

    #[test]
    fn selector_chains_and_shadowed_names_stay_unresolved() {
        let source = "package p\n\
            func a(self T) {\n\tself.helper()\n\tx().helper()\n\t_ = \"é\"; helper()\n}\n\
            func b(helper func()) {\n\thelper()\n}\n\
            func c() {\n\tok, helper := f()\n\thelper()\n}\n\
            func d() {\n\tvar (\n\t\tn, helper func()\n\t)\n\thelper()\n}\n\
            func e() {\n\t// helper()\n\thelper()\n}\n";
        let files = package_files(&[("use.go", source, &["helper"])]);
        for (line, column) in [(3, 1), (4, 1), (8, 1), (12, 1), (18, 1)] {
            assert_eq!(
                target(&files, "use.go", &call("helper", line, column)),
                None
            );
        }
        for (line, column) in [(5, 10), (22, 1)] {
            let site = call("helper", line, column);
            assert_eq!(target(&files, "use.go", &site), Some("helper"));
        }
    }

    #[test]
    fn unannotated_callers_builtins_and_other_kinds_are_declined() {
        let source = "package p\nfunc caller() {\n\tlen()\n}\n";
        let mut files = package_files(&[("use.go", source, &["len"])]);
        assert_eq!(target(&files, "use.go", &call("len", 3, 1)), None);
        files.insert("use.go".into(), file(CALLER, &["helper"]));
        let mut site = call("helper", 4, 1);
        site["referenceKind"] = "function_ref".into();
        assert_eq!(target(&files, "use.go", &site), None);
        files.get_mut("use.go").unwrap()["go"].take();
        assert_eq!(target(&files, "use.go", &call("helper", 4, 1)), None);
    }
}
