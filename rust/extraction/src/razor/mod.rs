// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/razor-extractor.ts.
//!
//! Embedded C# (`@code`, `@functions`, `@{`) needs the C# extractor and is
//! deferred with an explicit error. Lines and columns match JavaScript: lines
//! split on `\n` only, columns count UTF-16 code units.

use crate::value::{json, Value};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

// The members of JavaScript's `\s`, as regex class contents. Rust's `\s`
// differs: it includes U+0085 and excludes U+FEFF.
macro_rules! ws {
    () => {
        r"\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}"
    };
}

// `[A-Za-z_][\w.]*` with ASCII `\w`, optionally followed by generic arguments.
macro_rules! type_expr {
    () => {
        concat!(r"([A-Za-z_][A-Za-z0-9_.]*(?:[", ws!(), r"]*<[^>]+>)?)")
    };
}

fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static Razor pattern")
}

static MODEL: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        "^[",
        ws!(),
        "]*@(?:model|inherits)[",
        ws!(),
        "]+",
        type_expr!()
    ))
});
static INJECT: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        "^[",
        ws!(),
        "]*@inject[",
        ws!(),
        "]+",
        type_expr!(),
        "[",
        ws!(),
        "]+[A-Za-z_]"
    ))
});
static TYPEOF: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"@typeof\([",
        ws!(),
        r"]*([A-Za-z_][A-Za-z0-9_.]*)[",
        ws!(),
        r"]*\)"
    ))
});
static TAG: LazyLock<Regex> = LazyLock::new(|| compile(r"<([A-Z][A-Za-z0-9_]*)(?-u:\b)([^>]*)>"));
static TYPE_ARGUMENT: LazyLock<Regex> = LazyLock::new(|| {
    compile(concat!(
        r"(?-u:\b)T[A-Za-z]*[",
        ws!(),
        "]*=[",
        ws!(),
        r#"]*"([A-Za-z_][A-Za-z0-9_.]*)""#
    ))
});
static TYPE_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| compile(concat!("[<>,", ws!(), "]+")));
static CODE_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| compile(concat!(r"@(?:code|functions)(?-u:\b)[", ws!(), r"]*\{|@\{")));

/// Framework components are not defined in-repo, so references would dangle.
const BUILTIN_COMPONENTS: &[&str] = &[
    "Router",
    "Found",
    "NotFound",
    "RouteView",
    "AuthorizeRouteView",
    "LayoutView",
    "CascadingValue",
    "CascadingAuthenticationState",
    "AuthorizeView",
    "Authorized",
    "NotAuthorized",
    "Authorizing",
    "EditForm",
    "DataAnnotationsValidator",
    "ValidationSummary",
    "ValidationMessage",
    "InputText",
    "InputNumber",
    "InputCheckbox",
    "InputSelect",
    "InputDate",
    "InputTextArea",
    "InputRadio",
    "InputRadioGroup",
    "InputFile",
    "PageTitle",
    "HeadContent",
    "HeadOutlet",
    "Virtualize",
    "DynamicComponent",
    "ErrorBoundary",
    "SectionContent",
    "SectionOutlet",
    "FocusOnNavigate",
    "NavLink",
    "Microsoft",
];

fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{B}' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn last_segment(text: &str) -> &str {
    text.rsplit('.').next().unwrap_or(text)
}

fn starts_uppercase(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_uppercase())
}

fn type_names(expression: &str) -> impl Iterator<Item = &str> {
    TYPE_SEPARATOR
        .split(expression)
        .map(last_segment)
        .filter(|name| {
            starts_uppercase(name) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn component_name(path: &str) -> &str {
    let file = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path);
    for extension in [".razor", ".cshtml"] {
        if let Some(at) = file.len().checked_sub(extension.len()) {
            if file.as_bytes()[at..].eq_ignore_ascii_case(extension.as_bytes()) {
                // The matched suffix is ASCII, so `at` is a char boundary.
                return &file[..at];
            }
        }
    }
    file
}

fn component_id(path: &str, name: &str) -> String {
    let digest = Sha256::digest(format!("{path}:component:{name}:1").as_bytes());
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("component:{hex}")
}

/// Byte index of the `}` closing the `{` at `open`, ignoring braces in quoted
/// literals and comments. Every delimiter is ASCII, so scanning bytes is safe.
fn matching_brace(source: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < source.len() {
        match source[i] {
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < source.len() && source[i] != quote {
                    if source[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            b'/' if source.get(i + 1) == Some(&b'/') => {
                while i < source.len() && source[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if source.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < source.len() && !(source[i] == b'*' && source.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 1;
            }
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Blank and unbalanced blocks contribute nothing in the reference extractor,
/// so only a balanced block with content forces a deferral.
fn reject_embedded_csharp(source: &str) -> Result<(), String> {
    let mut from = 0;
    while let Some(found) = CODE_BLOCK.find_at(source, from) {
        from = found.end();
        let open = found.end() - 1;
        if let Some(close) = matching_brace(source.as_bytes(), open) {
            if !source[open + 1..close].chars().all(is_js_space) {
                let line = source[..open].matches('\n').count() + 1;
                return Err(format!("defer: embedded C# block at line {line}"));
            }
            from = close;
        }
    }
    Ok(())
}

pub fn extract(path: &str, source: &str) -> Result<Value, String> {
    reject_embedded_csharp(source)?;

    let name = component_name(path);
    let id = component_id(path, name);
    let lines: Vec<&str> = source.split('\n').collect();
    let node = json!({
        "id": id.as_str(),
        "kind": "component",
        "name": name,
        "qualifiedName": format!("{path}::{name}"),
        "filePath": path,
        "language": "razor",
        "startLine": 1,
        "endLine": lines.len(),
        "startColumn": 0,
        "endColumn": lines.last().map_or(0, |line| utf16_len(line)),
        "isExported": true,
    });

    let mut references = Vec::new();
    let mut push = |name: &str, line: usize, column: usize| {
        references.push(json!({
            "fromNodeId": id.as_str(),
            "referenceName": name,
            "referenceKind": "references",
            "line": line,
            "column": column,
            "filePath": path,
            "language": "razor",
        }));
    };

    for (index, line) in lines.iter().enumerate() {
        for pattern in [&MODEL, &INJECT] {
            if let Some(found) = pattern.captures(line) {
                for name in type_names(&found[1]) {
                    push(name, index + 1, 0);
                }
            }
        }
        for found in TYPEOF.captures_iter(line) {
            let name = last_segment(&found[1]);
            if starts_uppercase(name) {
                let start = found.get(0).map_or(0, |m| m.start());
                push(name, index + 1, utf16_len(&line[..start]));
            }
        }
    }

    if path.to_lowercase().ends_with(".razor") {
        for (index, line) in lines.iter().enumerate() {
            for found in TAG.captures_iter(line) {
                let name = &found[1];
                if BUILTIN_COMPONENTS.contains(&name) {
                    continue;
                }
                // The name follows the one-unit `<`.
                let start = found.get(0).map_or(0, |m| m.start());
                push(name, index + 1, utf16_len(&line[..start]) + 1);
                for argument in TYPE_ARGUMENT.captures_iter(&found[2]) {
                    let name = last_segment(&argument[1]);
                    if starts_uppercase(name) {
                        push(name, index + 1, 0);
                    }
                }
            }
        }
    }

    Ok(json!({
        "nodes": [node],
        "edges": [],
        "unresolvedReferences": references,
        "errors": [],
        "durationMs": 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn references(result: &Value) -> Vec<(String, u64, u64)> {
        result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["referenceName"].as_str().unwrap().to_owned(),
                    r["line"].as_u64().unwrap(),
                    r["column"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    fn expected(items: &[(&str, u64, u64)]) -> Vec<(String, u64, u64)> {
        items
            .iter()
            .map(|&(name, line, column)| (name.to_owned(), line, column))
            .collect()
    }

    #[test]
    fn component_node_shape() {
        let result = extract("Pages/Home.RAZOR", "a\r\n😀x").unwrap();
        let node = &result["nodes"][0];
        let id = node["id"].as_str().unwrap();
        assert!(id.starts_with("component:"));
        assert_eq!(id.len(), "component:".len() + 32);
        assert_eq!(node["name"], "Home");
        assert_eq!(node["qualifiedName"], "Pages/Home.RAZOR::Home");
        assert_eq!(node["endLine"], 2);
        assert_eq!(node["endColumn"], 3);
        assert!(node.get("updatedAt").is_none());
    }

    #[test]
    fn directives_in_order() {
        let source = "@model App.Models.Page<Item, string>\r\n@inject ILogger<Home> log\r\n😀 @typeof( App.MainLayout )";
        assert_eq!(
            references(&extract("View.cshtml", source).unwrap()),
            expected(&[
                ("Page", 1, 0),
                ("Item", 1, 0),
                ("ILogger", 2, 0),
                ("Home", 2, 0),
                ("MainLayout", 3, 3),
            ])
        );
    }

    #[test]
    fn razor_tags_use_utf16_columns_and_skip_builtins() {
        let source = "😀<Grid TItem=\"App.CatalogItem\"><NavLink></Grid><div/>";
        assert_eq!(
            references(&extract("a.razor", source).unwrap()),
            expected(&[("Grid", 1, 3), ("CatalogItem", 1, 0)])
        );
        assert!(references(&extract("a.cshtml", source).unwrap()).is_empty());
    }

    #[test]
    fn defers_only_nonblank_balanced_blocks() {
        for source in [
            "@code { int x; }",
            "@functions\n{ var s = \"}\"; }",
            "@{ /* } */ }",
        ] {
            assert!(extract("a.razor", source)
                .unwrap_err()
                .starts_with("defer: "));
        }
        for source in ["@code { \r\n }", "@{ int x;", "@codex { y }"] {
            assert!(extract("a.razor", source).is_ok(), "{source}");
        }
    }
}
