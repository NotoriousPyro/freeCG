// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/dfm-extractor.ts for Delphi DFM/FMX forms.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns are UTF-16
//! code units and lines break on `\n` only, as in the reference. The line scan
//! is deliberately as approximate as the reference: the first line ending in
//! the closing character ends a skipped value, even inside a nested one.

use crate::value::{json, Value};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

// JavaScript `\s`. Rust's `\s` adds U+0085 and lacks U+FEFF.
const WS: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// Compile a reference pattern, with `~` standing for JavaScript `\s` and `@`
/// for its ASCII `\w`.
fn js_regex(pattern: &str) -> Regex {
    let pattern = pattern.replace('~', WS).replace('@', "[0-9A-Za-z_]");
    Regex::new(&pattern).expect("static pattern")
}

static OBJECT: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"^~*(?:object|inherited|inline)~+(@+)~*:~*(@+)"));
static EVENT: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^~*On@+~*=~*(@+)~*$"));
static END: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^~*end~*$"));
/// Opens a multi-line string list or item collection.
static MULTILINE: LazyLock<Regex> = LazyLock::new(|| js_regex(r"=~*([(<])~*$"));
static CLOSE_LIST: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\)~*$"));
static CLOSE_ITEMS: LazyLock<Regex> = LazyLock::new(|| js_regex(r">~*$"));

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn node_id(path: &str, kind: &str, name: &str, line: usize) -> String {
    let digest = Sha256::digest(format!("{path}:{kind}:{name}:{line}"));
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{kind}:{hex}")
}

pub fn extract(path: &str, source: &str) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let lines: Vec<&str> = source.split('\n').collect();
    let file_id = node_id(path, "file", path, 1);
    let name = match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    };
    let mut nodes = vec![json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "pascal", "updatedAt": now,
        "startLine": 1, "endLine": lines.len(),
        "startColumn": 0, "endColumn": units(lines[lines.len() - 1]),
    })];
    let mut edges = Vec::new();
    let mut refs = Vec::new();
    // Open components. The file owns whatever is outside them.
    let mut stack: Vec<String> = Vec::new();
    let mut skip_until: Option<&Regex> = None;

    for (index, &text) in lines.iter().enumerate() {
        let line = index + 1;
        if let Some(close) = skip_until {
            if close.is_match(text) {
                skip_until = None;
            }
            continue;
        }
        if let Some(open) = MULTILINE.captures(text) {
            skip_until = Some(if &open[1] == "(" {
                &*CLOSE_LIST
            } else {
                &*CLOSE_ITEMS
            });
            continue;
        }
        let owner = stack.last().unwrap_or(&file_id);
        if let Some(found) = OBJECT.captures(text) {
            let name = &found[1];
            let id = node_id(path, "component", name, line);
            nodes.push(json!({
                "id": id, "kind": "component", "name": name,
                "qualifiedName": format!("{path}#{name}"),
                "filePath": path, "language": "pascal", "updatedAt": now,
                "startLine": line, "endLine": line,
                "startColumn": 0, "endColumn": units(text),
                "signature": &found[2],
            }));
            edges.push(json!({"source": owner, "target": id, "kind": "contains"}));
            stack.push(id);
        } else if let Some(found) = EVENT.captures(text) {
            refs.push(json!({
                "fromNodeId": owner, "referenceName": &found[1],
                "referenceKind": "references", "line": line, "column": 0,
            }));
        } else if END.is_match(text) {
            stack.pop();
        }
    }

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = nodes.into();
    result["edges"] = edges.into();
    result["unresolvedReferences"] = refs.into();
    Ok(result)
}

// Expected values, IDs included, were taken from the TypeScript extractor.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut result = extract(path, source).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert `(parent, component)` edges and `(owner, handler, line)`
    /// references by name, with `file` for the file node.
    fn check(source: &str, components: &[(&str, &str)], handlers: &[(&str, &str, u64)]) {
        let result = run("A.dfm", source);
        let nodes = result["nodes"].as_array().unwrap();
        let name = |id: &Value| {
            let node = nodes.iter().find(|n| &n["id"] == id).unwrap();
            match node["kind"].as_str().unwrap() {
                "file" => "file",
                _ => node["name"].as_str().unwrap(),
            }
        };
        let edges: Vec<_> = result["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| (name(&e["source"]), name(&e["target"])))
            .collect();
        let refs: Vec<_> = result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    name(&r["fromNodeId"]),
                    r["referenceName"].as_str().unwrap(),
                    r["line"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(edges, components, "{source}");
        assert_eq!(refs, handlers, "{source}");
        assert_eq!(nodes.len(), components.len() + 1, "{source}");
    }

    #[test]
    fn form_shape_ids_and_utf16_columns() {
        let source = concat!(
            "object A: TA\r\n  OnCreate = Go\r\n  object B: TB [0]\r\n",
            "    OnClick = Hit\r\n  end\r\nend\r\n// \u{1F600}",
        );
        let file = "file:a439e5bd88f7df6b39fe8f3b732fb52d";
        let a = "component:ee44f8897390029317eb204c2c213c7f";
        let b = "component:98005a777793f350af9897a2725027c7";
        assert_eq!(
            run("f/A.dfm", source),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "A.dfm", "qualifiedName": "f/A.dfm",
                    "filePath": "f/A.dfm", "language": "pascal",
                    "startLine": 1, "endLine": 7, "startColumn": 0, "endColumn": 5,
                }, {
                    "id": a, "kind": "component", "name": "A", "qualifiedName": "f/A.dfm#A",
                    "filePath": "f/A.dfm", "language": "pascal", "signature": "TA",
                    "startLine": 1, "endLine": 1, "startColumn": 0, "endColumn": 13,
                }, {
                    "id": b, "kind": "component", "name": "B", "qualifiedName": "f/A.dfm#B",
                    "filePath": "f/A.dfm", "language": "pascal", "signature": "TB",
                    "startLine": 3, "endLine": 3, "startColumn": 0, "endColumn": 19,
                }],
                "edges": [
                    {"source": file, "target": a, "kind": "contains"},
                    {"source": a, "target": b, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": a, "referenceName": "Go",
                    "referenceKind": "references", "line": 2, "column": 0,
                }, {
                    "fromNodeId": b, "referenceName": "Hit",
                    "referenceKind": "references", "line": 4, "column": 0,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn files_without_components_are_only_a_file_node() {
        let cases = [
            (
                "A.dfm",
                "",
                "file:819500d5e92e094dad0e7c5162f8a31e",
                "A.dfm",
                1,
                0,
            ),
            // Binary form.
            (
                "x/A.fmx",
                "TPF0\0\x01",
                "file:c11a776b78003e3d54ef883de6b9330a",
                "A.fmx",
                1,
                6,
            ),
            (
                "d/",
                "\n",
                "file:500c0598fb3d83218967e059e42f1e6b",
                "d/",
                2,
                0,
            ),
            (
                "a\\B.dfm",
                "\u{E9}\u{1F600}\r",
                "file:f602d9ebb8ce9cde101499dd7fa084ee",
                "a\\B.dfm",
                1,
                4,
            ),
        ];
        for (path, source, id, name, end_line, end_column) in cases {
            assert_eq!(
                run(path, source),
                json!({
                    "nodes": [{
                        "id": id, "kind": "file", "name": name, "qualifiedName": path,
                        "filePath": path, "language": "pascal",
                        "startLine": 1, "endLine": end_line,
                        "startColumn": 0, "endColumn": end_column,
                    }],
                    "edges": [], "unresolvedReferences": [], "errors": [], "durationMs": 0,
                })
            );
        }
    }

    #[test]
    fn repeated_names_have_distinct_ids() {
        let result = run(
            "A.dfm",
            "\u{A0}object A: TA \u{1F600}\u{E9}\r\nobject A: TA",
        );
        let nodes = &result["nodes"];
        assert_eq!(nodes[1]["id"], "component:1c218119f716a1dfcb957e21c211e097");
        assert_eq!(nodes[1]["endColumn"], 18);
        assert_eq!(nodes[2]["id"], "component:18a807b6e023025313dbaa3991da842e");
        assert_eq!(result["edges"][1]["source"], nodes[1]["id"]);
    }

    #[test]
    fn multiline_values_are_skipped() {
        let a = [("file", "A")];
        check(
            "object A: TA\nColumns = <\nitem\nOnClick = Hidden\nend\nitem\nend>\nOnShow = Seen",
            &a,
            &[("A", "Seen", 8)],
        );
        check(
            "object A: TA\nS = (\nOnA = No\nobject X: TX\n'y') \u{A0}\r\nOnB = Yes",
            &a,
            &[("A", "Yes", 6)],
        );
        // Values with content on the opening line are not skipped.
        check(
            "object A: TA\nS = ('a'\nOnA = One\nT = <>\nOnB = Two\nBin = {\nOnC = Three}\nOnD = Four",
            &a,
            &[("A", "One", 3), ("A", "Two", 5), ("A", "Four", 8)],
        );
        check("object A: TA\nS = (\nOnA = No\nend", &a, &[]);
    }

    #[test]
    fn first_close_ends_a_nested_collection() {
        check(
            "object A: TA\nC = <\nitem\nD = <\nitem\nend>\nOnInner = Leak\nend>\nOnShow = Late",
            &[("file", "A")],
            &[("A", "Leak", 7), ("A", "Late", 9)],
        );
    }

    #[test]
    fn unbalanced_blocks_follow_the_reference() {
        // An untyped object opens nothing, yet its `end` still closes A.
        check(
            "object A: TA\nobject TLabel\nOnClick = X\nend\nobject C: TC\nend",
            &[("file", "A"), ("file", "C")],
            &[("A", "X", 3)],
        );
        check(
            "end\nend\nobject A: TA\nend\nend\nobject B: TB\nend",
            &[("file", "A"), ("file", "B")],
            &[],
        );
    }

    #[test]
    fn event_values_are_single_ascii_words() {
        check(
            "object A: TA\nOnA = Mod.Handler\nonclick = lower\nOnB = nil\nOn = X\n\
             OnC = 'q'\nX.OnD = Y\nOnE=E1\nOnF = \u{C9}a",
            &[("file", "A")],
            &[("A", "nil", 4), ("A", "E1", 8)],
        );
    }

    #[test]
    fn whitespace_is_javascript_whitespace() {
        // U+FEFF and U+00A0 count, U+0085 does not.
        check(
            "\u{FEFF}object A: TA\n\u{85}OnA = X\n\u{A0}OnB = Y\u{2003}\n\u{FEFF}end\u{85}\nOnC = Z",
            &[("file", "A")],
            &[("A", "Y", 3), ("A", "Z", 5)],
        );
    }

    #[test]
    fn dotfiles_and_unrelated_extensions_defer() {
        for path in [".dfm", "dir/.fmx", "other.txt"] {
            assert!(
                crate::extract(path, "pascal", "")
                    .unwrap_err()
                    .starts_with("defer:"),
                "{path}"
            );
        }
    }

    #[test]
    fn keywords_and_names() {
        check(
            "inherited A: TA\n\tinline B:TB\nobject\u{A0}C : TC\nObject D: TD\nEND\nend;\n\
             objectE: TE\nobject \u{C9}a: TB\nobject F\u{E9}: TF\nobject G: \u{C9}\nOnX = H",
            &[("file", "A"), ("A", "B"), ("B", "C")],
            &[("C", "H", 11)],
        );
    }
}
