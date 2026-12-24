// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Vue, Astro and Svelte single-file components, ported from
//! SpannerCG's `src/extraction/{vue,astro,svelte}-extractor.ts`. Script blocks go through
//! `crate::extract`; markup is scanned line by line. Columns are UTF-16 units.

mod astro;
use crate::value::{json, Value};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// JavaScript's `\s`, which differs from Rust's Unicode `\s` (U+0085, U+FEFF).
const WS: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

fn pattern(source: &str) -> Regex {
    Regex::new(&source.replace("{ws}", WS)).expect("static pattern")
}

static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?s)<script({ws}[^>]*)?>(.*?)</script>"));
// The reference uses a backreference; the alternation is equivalent.
static COVERED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?s)<script(?:{ws}[^>]*)?>.*?</script>|<style(?:{ws}[^>]*)?>.*?</style>")
});
static TYPESCRIPT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"lang{ws}*={ws}*["'](?:ts|typescript)["']"#));
static VUE_TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"<([A-Za-z][A-Za-z0-9_-]*)(?-u:\b)"));
static COMPONENT_TAG: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"<([A-Z][a-zA-Z0-9_$]*)(?-u:\b)"));
static EXPRESSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{([^}#/:@][^}]*)\}"));
static CALL: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?-u:\b)([a-zA-Z_$][A-Za-z0-9_$.]*){ws}*\("));

const VUE_BUILTINS: [&str; 7] = [
    "Transition",
    "TransitionGroup",
    "KeepAlive",
    "Suspense",
    "Teleport",
    "Component",
    "Slot",
];
const SVELTE_RUNES: [&str; 8] = [
    "$props",
    "$state",
    "$derived",
    "$effect",
    "$bindable",
    "$inspect",
    "$host",
    "$snippet",
];

#[derive(Default)]
struct Bundle {
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
    errors: Vec<Value>,
}

fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

fn newlines(text: &str) -> u64 {
    text.bytes().filter(|&b| b == b'\n').count() as u64
}

fn take(result: &mut Value, key: &str) -> Result<Vec<Value>, String> {
    match result[key].take() {
        Value::Array(values) => Ok(*values),
        _ => Err(format!("defer: script result has no {key}")),
    }
}

/// Shift a present, nonzero line number.
fn shift(value: &mut Value, key: &str, by: u64) {
    if let Some(line) = value[key].as_u64().filter(|&line| line != 0) {
        value[key] = (line + by).into();
    }
}

fn component(path: &str, language: &str, source: &str) -> Result<(String, Value), String> {
    let file = path
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path);
    let name = file.strip_suffix(&format!(".{language}")).unwrap_or(file);
    let hash: String = Sha256::digest(format!("{path}:component:{name}:1").as_bytes())
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let id = format!("component:{hash}");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let node = json!({
        "id": id, "kind": "component", "name": name,
        "qualifiedName": format!("{path}::{name}"),
        "filePath": path, "language": language,
        "startLine": 1, "endLine": newlines(source) + 1,
        "startColumn": 0, "endColumn": utf16(source.rsplit('\n').next().unwrap_or("")),
        "isExported": true, "updatedAt": now,
    });
    Ok((id, node))
}

fn scripts(
    path: &str,
    language: &str,
    source: &str,
    parent: &str,
    out: &mut Bundle,
) -> Result<(), String> {
    let (mut cursor, mut line) = (0, 0);
    for found in SCRIPT.captures_iter(source) {
        let whole = found.get(0).expect("match");
        let attrs = found.get(1).map_or("", |m| m.as_str());
        let content = found.get(2).map_or("", |m| m.as_str());
        let script = if TYPESCRIPT.is_match(attrs) {
            "typescript"
        } else {
            "javascript"
        };
        // Content starts after the opening tag's `>`, on that same line.
        let opening = whole.as_str().split('>').next().unwrap_or("");
        line += newlines(&source[cursor..whole.start()]);
        cursor = whole.start();
        let offset = line + newlines(opening);
        append_script(out, parent, path, language, script, content, offset)?;
    }
    Ok(())
}

fn append_script(
    out: &mut Bundle,
    parent: &str,
    path: &str,
    language: &str,
    script: &str,
    content: &str,
    offset: u64,
) -> Result<(), String> {
    // IDs deliberately keep the block-relative line, as the reference does.
    let mut result = crate::extract(path, script, content)?;
    for mut node in take(&mut result, "nodes")? {
        for key in ["startLine", "endLine"] {
            let line = node[key]
                .as_u64()
                .ok_or_else(|| format!("defer: script node has no {key}"))?;
            node[key] = (line + offset).into();
        }
        node["language"] = language.into();
        out.edges
            .push(json!({"source": parent, "target": node["id"], "kind": "contains"}));
        out.nodes.push(node);
    }
    for mut edge in take(&mut result, "edges")? {
        if edge.get("line").is_some() {
            shift(&mut edge, "line", offset);
        }
        out.edges.push(edge);
    }
    for mut reference in take(&mut result, "unresolvedReferences")? {
        let line = reference["line"]
            .as_u64()
            .ok_or("defer: script reference has no line")?;
        reference["line"] = (line + offset).into();
        reference["filePath"] = path.into();
        reference["language"] = language.into();
        out.refs.push(reference);
    }
    for mut error in take(&mut result, "errors")? {
        if error.get("line").is_some() {
            shift(&mut error, "line", offset);
        }
        out.errors.push(error);
    }
    Ok(())
}

/// Lines outside `<script>` and `<style>`, numbered from 1. A line shared with
/// either block is skipped whole.
fn markup(source: &str) -> Vec<(u64, &str)> {
    let mut covered = Vec::new();
    let (mut at, mut line) = (0, 0);
    for block in COVERED.find_iter(source) {
        line += newlines(&source[at..block.start()]);
        let end = line + newlines(block.as_str());
        covered.push((line, end));
        (at, line) = (block.end(), end);
    }
    // Ranges are ordered, so one cursor serves every line.
    let mut next = 0;
    source
        .split('\n')
        .enumerate()
        .filter(|&(index, _)| {
            let index = index as u64;
            while covered.get(next).is_some_and(|&(_, end)| end < index) {
                next += 1;
            }
            !covered.get(next).is_some_and(|&(start, _)| start <= index)
        })
        .map(|(index, text)| (index as u64 + 1, text))
        .collect()
}

fn reference(
    from: &str,
    name: &str,
    kind: &str,
    line: u64,
    column: usize,
    path: &str,
    language: &str,
) -> Value {
    json!({
        "fromNodeId": from, "referenceName": name, "referenceKind": kind,
        "line": line, "column": column, "filePath": path, "language": language,
    })
}

fn pascal(name: &str) -> String {
    name.split('-')
        .flat_map(|part| {
            let mut chars = part.chars();
            chars
                .next()
                .map(|c| c.to_ascii_uppercase())
                .into_iter()
                .chain(chars)
        })
        .collect()
}

fn template(path: &str, language: &str, source: &str, from: &str, out: &mut Bundle) {
    let lines = markup(source);
    let svelte = language == "svelte";
    if svelte {
        for &(line, text) in &lines {
            for found in EXPRESSION.captures_iter(text) {
                let start = utf16(&text[..found.get(0).expect("match").start()]);
                let expression = &found[1];
                for call in CALL.captures_iter(expression) {
                    let name = &call[1];
                    if SVELTE_RUNES.contains(&name)
                        || matches!(name, "if" | "else" | "each" | "await")
                    {
                        continue;
                    }
                    // The reference omits the `{` from this column.
                    let column = start + utf16(&expression[..call.get(0).expect("match").start()]);
                    out.refs
                        .push(reference(from, name, "calls", line, column, path, language));
                }
            }
        }
    }
    let tag = if svelte { &COMPONENT_TAG } else { &VUE_TAG };
    for &(line, text) in &lines {
        let (mut at, mut column) = (0, 0);
        for found in tag.captures_iter(text) {
            let start = found.get(0).expect("match").start();
            column += utf16(&text[at..start]);
            at = start;
            let raw = &found[1];
            let name = if svelte || raw.starts_with(|c: char| c.is_ascii_uppercase()) {
                raw.to_string()
            } else if raw.contains('-') {
                pascal(raw)
            } else {
                continue;
            };
            if !svelte && VUE_BUILTINS.contains(&name.as_str()) {
                continue;
            }
            out.refs.push(reference(
                from,
                &name,
                "references",
                line,
                column + 1,
                path,
                language,
            ));
        }
    }
}

pub fn extract(path: &str, language: &str, source: &str) -> Result<Value, String> {
    if !matches!(language, "vue" | "svelte" | "astro") {
        return Err(format!("defer: unsupported component language {language}"));
    }
    let (id, node) = component(path, language, source)?;
    let mut out = Bundle {
        nodes: vec![node],
        ..Bundle::default()
    };
    if language == "astro" {
        astro::populate(path, source, &id, &mut out)?;
    } else {
        scripts(path, language, source, &id, &mut out)?;
        template(path, language, source, &id, &mut out);
        if language == "svelte" {
            out.refs.retain(|r| {
                !r["referenceName"]
                    .as_str()
                    .is_some_and(|name| SVELTE_RUNES.contains(&name))
            });
        }
    }
    Ok(json!({
        "nodes": out.nodes, "edges": out.edges,
        "unresolvedReferences": out.refs, "errors": out.errors,
        "durationMs": 0,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(result: &Value) -> Vec<(&str, &str, u64, u64)> {
        result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["referenceName"].as_str().unwrap(),
                    r["referenceKind"].as_str().unwrap(),
                    r["line"].as_u64().unwrap(),
                    r["column"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn component_node_and_vue_tags() {
        let source = "<template>\n\u{1f600}<my-button/><KeepAlive><keep-alive><div><Modal>\n</template>\n<style>\n.a::after { content: '<Skip>' }\n</style>\n\u{1f600}";
        let result = extract("src\\App.vue", "vue", source).unwrap();
        let node = &result["nodes"][0];
        assert_eq!(node["name"], "App");
        assert_eq!(node["qualifiedName"], "src\\App.vue::App");
        assert_eq!(node["endLine"], 7);
        assert_eq!(node["endColumn"], 2);
        let id = node["id"].as_str().unwrap();
        assert!(id.starts_with("component:") && id.len() == 42);
        assert_eq!(
            refs(&result),
            [
                ("MyButton", "references", 2, 3),
                ("Modal", "references", 2, 43),
            ]
        );
    }

    #[test]
    fn svelte_calls_precede_tags_and_keep_reference_columns() {
        let source = "<Card class={cn(a, $state(1))}/>\n{#if ok()}\n\u{1f600}{ obj.run () }";
        let result = extract("Card.svelte", "svelte", source).unwrap();
        assert_eq!(
            refs(&result),
            [
                ("cn", "calls", 1, 12),
                // `\b` falls after `$`, so the reference records `state` too.
                ("state", "calls", 1, 19),
                ("obj.run", "calls", 3, 3),
                ("Card", "references", 1, 1),
            ]
        );
    }

    #[test]
    fn scripts_are_offset_and_contained() {
        let source =
            "<template/>\n<script setup\n  lang=\"ts\">\nfunction hello() { world(); }\n</script>\n";
        let result = extract("A.vue", "vue", source).unwrap();
        let nodes = result["nodes"].as_array().unwrap();
        let hello = nodes.iter().find(|n| n["name"] == "hello").unwrap();
        assert_eq!(hello["startLine"], 4);
        assert_eq!(hello["language"], "vue");
        assert!(result["edges"].as_array().unwrap().iter().any(|e| {
            e["kind"] == "contains" && e["source"] == nodes[0]["id"] && e["target"] == hello["id"]
        }));
        assert!(refs(&result)
            .iter()
            .any(|r| r.0 == "world" && r.1 == "calls" && r.2 == 4));
    }

    #[test]
    fn other_languages_defer() {
        assert!(extract("a.txt", "text", "")
            .unwrap_err()
            .starts_with("defer:"));
    }
}
