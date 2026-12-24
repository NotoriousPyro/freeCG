// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/liquid-extractor.ts.
//!
//! Output matches `decode::decode` except that nodes carry no `updatedAt`.
//! Columns are UTF-16 code units and lines break on `\n` only, as in the
//! reference. `Err("defer: ...")` marks input this port does not represent.
mod json;

use crate::value::{json, Value};
use json::{Fail, Json};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::LazyLock};

// JavaScript `\s`. Rust's `\s` adds U+0085 and lacks U+FEFF.
const WS: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

/// Compile a reference pattern, with `~` standing for JavaScript `\s`.
fn js_regex(pattern: &str) -> Regex {
    Regex::new(&pattern.replace('~', WS)).expect("static pattern")
}

static SNIPPET: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r#"\{%-?~*(render|include)~+['"]([^'"]+)['"]"#));
static SECTION: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r#"\{%-?~*(section)~+['"]([^'"]+)['"]"#));
static SCHEMA: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"\{%-?~*schema~*-?%\}((?s:.)*?)\{%-?~*endschema~*-?%\}"));
static ASSIGN: LazyLock<Regex> = LazyLock::new(|| js_regex(r"\{%-?~*assign~+([A-Za-z0-9_]+)~*="));

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    /// Byte offset of each line start.
    lines: Vec<usize>,
    file_id: String,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
}

impl<'a> Extractor<'a> {
    fn new(path: &'a str, source: &'a str) -> Self {
        let lines = std::iter::once(0)
            .chain(source.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        let mut out = Self {
            path,
            source,
            lines,
            file_id: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            refs: Vec::new(),
        };
        out.file_id = out.id("file", path, 1);
        let name = match path.rsplit('/').next() {
            Some(name) if !name.is_empty() => name,
            _ => path,
        };
        let (end_line, end_column) = out.position(source.len());
        let file = json!({
            "id": out.file_id, "kind": "file", "name": name, "qualifiedName": path,
            "filePath": path, "language": "liquid", "startLine": 1, "endLine": end_line,
            "startColumn": 0, "endColumn": end_column,
        });
        out.nodes.push(file);
        out
    }

    fn id(&self, kind: &str, name: &str, line: usize) -> String {
        let digest = Sha256::digest(format!("{}:{kind}:{name}:{line}", self.path));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        format!("{kind}:{hex}")
    }

    /// One-based line and UTF-16 column of a byte offset.
    fn position(&self, at: usize) -> (usize, usize) {
        let line = self.lines.partition_point(|&start| start <= at);
        (line, units(&self.source[self.lines[line - 1]..at]))
    }

    /// Add a node and its containment edge. `key` is the name hashed into the
    /// id, `suffix` completes the qualified name.
    fn node(
        &mut self,
        kind: &str,
        name: &str,
        key: &str,
        suffix: &str,
        (line, column): (usize, usize),
        (end_line, end_column): (usize, usize),
    ) -> &mut Value {
        let id = self.id(kind, key, line);
        self.edges
            .push(json!({"source": self.file_id, "target": id, "kind": "contains"}));
        self.nodes.push(json!({
            "id": id, "kind": kind, "name": name,
            "qualifiedName": format!("{}::{suffix}", self.path),
            "filePath": self.path, "language": "liquid",
            "startLine": line, "endLine": end_line,
            "startColumn": column, "endColumn": end_column,
        }));
        self.nodes.last_mut().expect("node was just pushed")
    }

    fn reference(&mut self, name: String, (line, column): (usize, usize)) {
        self.refs.push(json!({
            "fromNodeId": self.file_id, "referenceName": name,
            "referenceKind": "references", "line": line, "column": column,
        }));
    }

    /// `render`, `include` and `section` tags.
    fn templates(&mut self, pattern: &Regex, folder: &str) {
        let source = self.source;
        for found in pattern.captures_iter(source) {
            let (tag, name) = (&found[1], &found[2]);
            let start = self.position(found.get_match().start());
            // The reference reports the start line even if the tag wraps.
            let end = (start.0, start.1 + units(&found[0]));
            let key = format!("import:{name}");
            self.node("import", name, name, &key, start, end)["signature"] = Value::from(&found[0]);
            let key = format!("{tag}:{name}");
            self.node("component", name, &key, &key, start, end);
            self.reference(format!("{folder}/{name}.liquid"), start);
        }
    }

    fn schemas(&mut self) -> Result<(), String> {
        let source = self.source;
        for found in SCHEMA.captures_iter(source) {
            let whole = found.get_match();
            let start = self.position(whole.start());
            let end = (self.position(whole.end()).0, 0);
            let name = match json::parse(&found[1]) {
                Ok(schema) => schema_name(&schema)?,
                Err(Fail::Invalid) => "schema".into(),
                Err(Fail::Defer(reason)) => return Err(reason),
            };
            let key = format!("schema:{name}");
            self.node("constant", &name, &key, &key, start, end);
        }
        Ok(())
    }

    fn assignments(&mut self) {
        let source = self.source;
        for found in ASSIGN.captures_iter(source) {
            let name = &found[1];
            let start = self.position(found.get_match().start());
            let end = (start.0, start.1 + units(&found[0]));
            self.node("variable", name, name, name, start, end);
        }
    }

    /// Shopify OS 2.0 JSON templates and section groups.
    fn json_sections(&mut self) -> Result<(), String> {
        let parsed = match json::parse(self.source) {
            Ok(parsed) => parsed,
            Err(Fail::Invalid) => return Ok(()),
            Err(Fail::Defer(reason)) => return Err(reason),
        };
        let sections = match parsed.get("sections") {
            Some(Json::Object(entries)) => entries.iter().map(|(_, value)| value).collect(),
            Some(Json::Array(items)) => items.iter().collect::<Vec<_>>(),
            _ => return Ok(()),
        };
        let mut seen = HashSet::new();
        for section in sections {
            let Some(Json::Text(kind)) = section.get("type") else {
                continue;
            };
            if seen.insert(kind) {
                self.reference(format!("sections/{}.liquid", text(kind)?), (1, 0));
            }
        }
        Ok(())
    }
}

fn text(units: &[u16]) -> Result<String, String> {
    String::from_utf16(units).map_err(|_| "defer: lone surrogate in Liquid JSON name".into())
}

/// `name`, or for a translation object its `en` entry, then its first value.
fn schema_name(schema: &Json) -> Result<String, String> {
    let name = match schema.get("name") {
        Some(names @ Json::Object(entries)) => match names.get("en") {
            Some(en) if en.truthy() => Some(en),
            _ => entries.first().map(|(_, value)| value),
        },
        Some(Json::Array(items)) => items.first(),
        Some(Json::Text(name)) if !name.is_empty() => return text(name),
        // Other scalars have neither `en` nor enumerable values.
        _ => None,
    };
    match name {
        Some(Json::Text(name)) if !name.is_empty() => text(name),
        Some(value) if value.truthy() => Err("defer: non-string Liquid schema name".into()),
        _ => Ok("schema".into()),
    }
}

pub fn extract(path: &str, source: &str) -> Result<Value, String> {
    let mut out = Extractor::new(path, source);
    if path.ends_with(".json") {
        out.json_sections()?;
    } else {
        out.templates(&SNIPPET, "snippets");
        out.templates(&SECTION, "sections");
        out.schemas()?;
        out.assignments();
    }
    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = out.nodes.into();
    result["edges"] = out.edges.into();
    result["unresolvedReferences"] = out.refs.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<'a>(result: &'a Value, kind: &str) -> Vec<&'a str> {
        result["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == kind)
            .map(|n| n["name"].as_str().unwrap())
            .collect()
    }

    fn references(result: &Value) -> Vec<&str> {
        result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["referenceName"].as_str().unwrap())
            .collect()
    }

    fn schema(body: &str) -> Result<String, String> {
        let result = extract(
            "s.liquid",
            &format!("{{% schema %}}{body}{{% endschema %}}"),
        )?;
        Ok(names(&result, "constant")[0].to_owned())
    }

    #[test]
    fn file_node_shape_and_id() {
        let result = extract("a.liquid", "x\r\n\u{1F600}b").unwrap();
        assert_eq!(
            result,
            json!({
                "nodes": [{
                    // sha256("a.liquid:file:a.liquid:1"), first 32 hex digits
                    "id": "file:fecf29f51818378b1fd56a6a27e2bed9",
                    "kind": "file", "name": "a.liquid", "qualifiedName": "a.liquid",
                    "filePath": "a.liquid", "language": "liquid",
                    "startLine": 1, "endLine": 2, "startColumn": 0, "endColumn": 3,
                }],
                "edges": [], "unresolvedReferences": [], "errors": [], "durationMs": 0,
            })
        );
        let empty = extract("dir/", "").unwrap();
        assert_eq!(empty["nodes"][0]["name"], "dir/");
        assert_eq!(empty["nodes"][0]["endLine"], 1);
        assert_eq!(empty["nodes"][0]["endColumn"], 0);
    }

    #[test]
    fn snippet_nodes_edges_and_utf16_columns() {
        let result = extract("t/a.liquid", "\n\u{1F600}{%- render 'caf\u{E9}', x: 1 %}").unwrap();
        let (import, component) = (&result["nodes"][1], &result["nodes"][2]);
        assert_eq!(import["kind"], "import");
        assert_eq!(import["signature"], "{%- render 'caf\u{E9}'");
        assert_eq!(import["qualifiedName"], "t/a.liquid::import:caf\u{E9}");
        assert_eq!(component["kind"], "component");
        assert_eq!(component["qualifiedName"], "t/a.liquid::render:caf\u{E9}");
        assert!(component.get("signature").is_none());
        for node in [import, component] {
            assert_eq!(node["startLine"], 2);
            assert_eq!(node["endLine"], 2);
            assert_eq!(node["startColumn"], 2);
            assert_eq!(node["endColumn"], 19);
        }
        assert_eq!(
            result["edges"],
            json!([
                {"source": result["nodes"][0]["id"], "target": import["id"], "kind": "contains"},
                {"source": result["nodes"][0]["id"], "target": component["id"], "kind": "contains"},
            ])
        );
        assert_eq!(
            result["unresolvedReferences"],
            json!([{
                "fromNodeId": result["nodes"][0]["id"],
                "referenceName": "snippets/caf\u{E9}.liquid",
                "referenceKind": "references", "line": 2, "column": 2,
            }])
        );
    }

    #[test]
    fn output_is_grouped_by_construct() {
        let result = extract(
            "a.liquid",
            "{% assign n = 1 %}{% section \"hero\" %}{% include 'b' %}{% render 'c' %}",
        )
        .unwrap();
        assert_eq!(names(&result, "component"), ["b", "c", "hero"]);
        assert_eq!(names(&result, "variable"), ["n"]);
        assert_eq!(
            references(&result),
            [
                "snippets/b.liquid",
                "snippets/c.liquid",
                "sections/hero.liquid"
            ]
        );
        assert_eq!(result["nodes"][7]["qualifiedName"], "a.liquid::n");
        assert_eq!(result["nodes"][7]["endColumn"], 13);
    }

    #[test]
    fn javascript_character_classes() {
        let hits = |source: &str| {
            let result = extract("a.liquid", source).unwrap();
            result["nodes"].as_array().unwrap().len() - 1
        };
        assert_eq!(hits("{%\u{FEFF}assign\u{A0}x = 1 %}"), 1);
        assert_eq!(hits("{%\u{85}assign x = 1 %}"), 0);
        assert_eq!(hits("{% assign \u{E9} = 1 %}"), 0);
        assert_eq!(hits("{% render name %}"), 0);
    }

    #[test]
    fn wrapped_tag_keeps_start_line() {
        let result = extract("a.liquid", "{% render\n'x' %}").unwrap();
        assert_eq!(result["nodes"][1]["endLine"], 1);
        assert_eq!(result["nodes"][1]["endColumn"], 13);
    }

    #[test]
    fn schema_span_and_no_content_leak() {
        let result = extract(
            "a.liquid",
            " {%- schema -%}\n{\"name\":\"Hero\",\"k\":\"secret\"}\n{%- endschema -%}",
        )
        .unwrap();
        let node = &result["nodes"][1];
        assert_eq!(node["qualifiedName"], "a.liquid::schema:Hero");
        assert_eq!(node["startLine"], 1);
        assert_eq!(node["startColumn"], 1);
        assert_eq!(node["endLine"], 3);
        assert_eq!(node["endColumn"], 0);
        assert!(!result.to_string().contains("secret"));
    }

    #[test]
    fn schema_names() {
        for (body, expected) in [
            (r#"{"name":"A"}"#, "A"),
            (r#"{"name":"A","name":"B"}"#, "B"),
            (r#"{"name":{"fr":"F","en":"E"}}"#, "E"),
            (r#"{"name":{"fr":"F","de":"D","en":""}}"#, "F"),
            // Array-index keys enumerate first, in numeric order.
            (r#"{"name":{"fr":"F","10":"T","9":"N","01":"Z"}}"#, "N"),
            (r#"{"name":["L"]}"#, "L"),
            (r#"{"name":{}}"#, "schema"),
            (r#"{"name":""}"#, "schema"),
            (r#"{"name":5}"#, "schema"),
            (r#"{"name":{"en":1e-999}}"#, "schema"),
            ("null", "schema"),
            ("[]", "schema"),
            (r#"{"name":"A",}"#, "schema"),
            ("", "schema"),
        ] {
            assert_eq!(schema(body).as_deref(), Ok(expected), "{body}");
        }
    }

    #[test]
    fn defers_what_it_cannot_represent() {
        for body in [
            r#"{"name":{"en":{"a":1}}}"#.to_owned(),
            r#"{"name":[7]}"#.to_owned(),
            r#"{"name":"\ud800"}"#.to_owned(),
            "[".repeat(1000),
        ] {
            assert!(schema(&body).unwrap_err().starts_with("defer: "));
        }
        // An unused lone surrogate does not matter.
        assert_eq!(schema(r#"{"x":"\ud800","name":"A"}"#).unwrap(), "A");
    }

    #[test]
    fn json_template_sections() {
        let result = extract(
            "templates/p.json",
            r#"{"sections":{"b":{"type":"main"},"a":{"type":"x"},"c":{"type":"main"},
               "d":null,"e":{"type":3},"2":{"type":"two"},"1":{"type":""}}}"#,
        )
        .unwrap();
        assert_eq!(
            references(&result),
            [
                "sections/.liquid",
                "sections/two.liquid",
                "sections/main.liquid",
                "sections/x.liquid"
            ]
        );
        assert_eq!(result["unresolvedReferences"][0]["line"], 1);
        assert_eq!(result["unresolvedReferences"][0]["column"], 0);
        assert_eq!(result["nodes"].as_array().unwrap().len(), 1);
        for source in ["{", "null", "[]", r#"{"sections":"x"}"#, "{% render 'x' %}"] {
            assert!(references(&extract("sections/g.json", source).unwrap()).is_empty());
        }
    }
}
