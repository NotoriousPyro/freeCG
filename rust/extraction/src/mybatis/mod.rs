// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/mybatis-extractor.ts.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns and the
//! statement offsets hashed into IDs are UTF-16 code units, and lines break on
//! `\n` only, as in the reference. XML without a mapper root yields just its
//! file node. `Err("defer: ...")` marks output this port cannot represent.

use crate::value::{json, Value};
use regex::{Captures, Regex};
use sha2::{Digest, Sha256};
use std::{
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

// JavaScript `\s`. Rust's `\s` adds U+0085 and lacks U+FEFF.
const WS: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";
const PREVIEW_UNITS: usize = 200;

/// Compile a reference pattern, with `~` standing for JavaScript `\s` and `%`
/// for its ASCII word boundary.
fn js_regex(pattern: &str) -> Regex {
    let pattern = pattern.replace('~', WS).replace('%', r"(?-u:\b)");
    Regex::new(&pattern).expect("static pattern")
}

/// `name = "value"` in either quote style. The reference pairs the quotes with
/// a backreference, which `regex` lacks, so each style has its own group.
fn attribute(prefix: &str, name: &str) -> Regex {
    js_regex(&format!(r#"{prefix}%{name}~*=~*(?:"([^"']+)"|'([^"']+)')"#))
}

fn value<'t>(found: &Captures<'t>) -> &'t str {
    found
        .get(1)
        .or_else(|| found.get(2))
        .expect("one quote style matched")
        .as_str()
}

fn find<'t>(pattern: &Regex, attrs: &'t str) -> Option<&'t str> {
    pattern.captures(attrs).map(|found| value(&found))
}

static MAPPER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"<mapper%([^>]*)>"));
static SQL_MAP: LazyLock<Regex> = LazyLock::new(|| js_regex(r"<sqlMap%([^>]*)>"));
static MYBATIS_OPEN: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<(select|insert|update|delete|sql)%([^>]*)>"));
static IBATIS_OPEN: LazyLock<Regex> =
    LazyLock::new(|| js_regex(r"<(select|insert|update|delete|sql|statement|procedure)%([^>]*)>"));
static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| attribute("", "namespace"));
static ID: LazyLock<Regex> = LazyLock::new(|| attribute("", "id"));
static RESULT: LazyLock<Regex> = LazyLock::new(|| attribute("", "resultType"));
static PARAMETER: LazyLock<Regex> = LazyLock::new(|| attribute("", "parameterType"));
static DATABASE: LazyLock<Regex> = LazyLock::new(|| attribute("", "databaseId"));
static INCLUDE: LazyLock<Regex> = LazyLock::new(|| attribute("<include%[^>]*", "refid"));
static TAG: LazyLock<Regex> = LazyLock::new(|| js_regex("<[^>]+>"));
static SPACE: LazyLock<Regex> = LazyLock::new(|| js_regex("~+"));

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Blank comments outside CDATA, keeping newlines and UTF-16 length. Byte
/// length may change, so all later offsets refer to the returned text.
fn strip_comments(source: &str) -> String {
    const CDATA: &str = "<![CDATA[";
    const COMMENT: &str = "<!--";
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("<!") {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let (open, close) = if tail.starts_with(CDATA) {
            (CDATA, "]]>")
        } else if tail.starts_with(COMMENT) {
            (COMMENT, "-->")
        } else {
            out.push_str("<!");
            rest = &tail[2..];
            continue;
        };
        let end = tail[open.len()..]
            .find(close)
            .map_or(tail.len(), |at| open.len() + at + close.len());
        let (section, after) = tail.split_at(end);
        if open == CDATA {
            out.push_str(section);
        } else {
            for c in section.chars() {
                match c {
                    '\n' => out.push('\n'),
                    _ => out.extend(std::iter::repeat_n(' ', c.len_utf16())),
                }
            }
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

struct Root<'a> {
    /// Empty only for an iBatis `<sqlMap>` without a namespace.
    namespace: &'a str,
    statements: &'static Regex,
    start: usize,
    end: usize,
}

/// MyBatis 3 `<mapper namespace>`, else iBatis 2 `<sqlMap>`.
fn find_root(source: &str) -> Option<Root<'_>> {
    let root = |found: &Captures<'_>, namespace, statements: &'static Regex, close: &str| {
        let start = found.get_match().end();
        Root {
            namespace,
            statements,
            start,
            end: source[start..]
                .find(close)
                .map_or(source.len(), |at| start + at),
        }
    };
    let attrs = |found: &Captures<'_>| {
        let range = found.get(1).expect("attributes always match").range();
        &source[range]
    };
    if let Some(found) = MAPPER.captures(source) {
        if let Some(namespace) = find(&NAMESPACE, attrs(&found)) {
            return Some(root(&found, namespace, &MYBATIS_OPEN, "</mapper>"));
        }
    }
    let found = SQL_MAP.captures(source)?;
    let namespace = find(&NAMESPACE, attrs(&found)).unwrap_or("");
    Some(root(&found, namespace, &IBATIS_OPEN, "</sqlMap>"))
}

fn node_id(path: &str, kind: &str, name: &str, position: usize) -> String {
    let digest = Sha256::digest(format!("{path}:{kind}:{name}:{position}"));
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{kind}:{hex}")
}

/// Qualified and display names. Without a namespace the statement ID carries
/// the qualifier as `Map.statement`.
fn qualify<'a>(namespace: &str, id: &'a str) -> (String, &'a str) {
    if !namespace.is_empty() {
        return (format!("{namespace}::{id}"), id);
    }
    match id.rsplit_once('.') {
        Some((map, name)) => (format!("{map}::{name}"), name),
        None => (id.to_owned(), id),
    }
}

fn signature(verb: &str, attrs: &str) -> String {
    if verb == "sql" {
        return "<sql>".into();
    }
    let mut out = verb.to_ascii_uppercase();
    for (label, pattern) in [
        ("param", &PARAMETER),
        ("result", &RESULT),
        ("databaseId", &DATABASE),
    ] {
        if let Some(value) = find(pattern, attrs) {
            out.push_str(&format!(" {label}={value}"));
        }
    }
    out
}

fn preview(body: &str) -> Result<String, String> {
    let text = TAG.replace_all(body, " ");
    let text = SPACE.replace_all(&text, " ");
    let text = text.trim_matches(' ');
    let mut length = 0;
    for (at, c) in text.char_indices() {
        if length == PREVIEW_UNITS {
            return Ok(text[..at].to_owned());
        }
        length += c.len_utf16();
        if length > PREVIEW_UNITS {
            return Err("defer: MyBatis SQL preview ends inside a surrogate pair".into());
        }
    }
    Ok(text.to_owned())
}

pub fn extract(path: &str, source: &str) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let source = strip_comments(source);
    let source = source.as_str();
    let lines: Vec<usize> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line = |at: usize| lines.partition_point(|&start| start <= at);

    let file_id = node_id(path, "file", path, 1);
    let name = match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    };
    let mut nodes = vec![json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "xml", "updatedAt": now,
        "startLine": 1, "endLine": lines.len(),
        "startColumn": 0, "endColumn": units(&source[lines[lines.len() - 1]..]),
    })];
    let mut edges = Vec::new();
    let mut refs = Vec::new();

    if let Some(root) = find_root(source) {
        let body = &source[..root.end];
        let mut at = root.start;
        // Last statement start, as a byte offset and its UTF-16 equivalent.
        let mut cursor = (0, 0);
        while let Some(open) = root.statements.captures_at(body, at) {
            let (tag, verb, attrs) = (open.get_match(), &open[1], &open[2]);
            let close = format!("</{verb}>");
            let Some(length) = body[tag.end()..].find(&close) else {
                // Unclosed: the reference retries from the next character.
                at = tag.start() + 1;
                continue;
            };
            let sql = &body[tag.end()..tag.end() + length];
            let end = tag.end() + length + close.len();
            at = end;
            let Some(id) = find(&ID, attrs) else {
                continue;
            };
            cursor = (
                tag.start(),
                cursor.1 + units(&source[cursor.0..tag.start()]),
            );
            let (qualified, name) = qualify(root.namespace, id);
            // The offset separates same-named statements on one line.
            let statement = node_id(path, "method", &qualified, cursor.1);
            nodes.push(json!({
                "id": statement, "kind": "method", "name": name, "qualifiedName": qualified,
                "filePath": path, "language": "xml", "updatedAt": now,
                "signature": signature(verb, attrs), "docstring": preview(sql)?,
                "startLine": line(tag.start()), "endLine": line(end),
                "startColumn": 0, "endColumn": 0,
            }));
            edges.push(json!({"source": file_id, "target": statement, "kind": "contains"}));

            for include in INCLUDE.captures_iter(sql) {
                let refid = value(&include);
                let target = if refid.contains('.') {
                    refid.replace('.', "::")
                } else {
                    qualify(root.namespace, refid).0
                };
                refs.push(json!({
                    "fromNodeId": statement, "referenceName": target,
                    "referenceKind": "references",
                    "line": line(tag.end() + include.get_match().start()), "column": 0,
                }));
            }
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

    fn mapper(body: &str) -> Value {
        run("A.xml", &format!("<mapper namespace=\"N\">{body}</mapper>"))
    }

    /// Name and docstring of each statement.
    fn statements(result: &Value) -> Vec<(&str, &str)> {
        result["nodes"].as_array().unwrap()[1..]
            .iter()
            .map(|n| {
                (
                    n["name"].as_str().unwrap(),
                    n["docstring"].as_str().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn mapper_shape_ids_and_utf16_offsets() {
        let source = concat!(
            "<!-- \u{1F600}\n --><mapper namespace=\"a.B\">\n",
            "<sql id=\"cols\">id,\u{A0}<b/> n</sql>\n",
            "<select id='get' databaseId=\"pg\" resultType=\"R\" parameterType=\"P\">\n",
            "SELECT <include refid=\"cols\"/>\n",
            "<include refid='x.Y.z'/></select></mapper>\u{1F600}",
        );
        let file = "file:3d7d0ed6beeeb58b37e194ee3785ef1b";
        let cols = "method:068d3d316e92095969c9b4ad1ce35850";
        let get = "method:7ffdfa55b5ac0f9b90ded92077f1388a";
        assert_eq!(
            run("m/A.xml", source),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "A.xml", "qualifiedName": "m/A.xml",
                    "filePath": "m/A.xml", "language": "xml",
                    "startLine": 1, "endLine": 6, "startColumn": 0, "endColumn": 44,
                }, {
                    "id": cols, "kind": "method", "name": "cols", "qualifiedName": "a.B::cols",
                    "filePath": "m/A.xml", "language": "xml",
                    "signature": "<sql>", "docstring": "id, n",
                    "startLine": 3, "endLine": 3, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": get, "kind": "method", "name": "get", "qualifiedName": "a.B::get",
                    "filePath": "m/A.xml", "language": "xml",
                    "signature": "SELECT param=P result=R databaseId=pg", "docstring": "SELECT",
                    "startLine": 4, "endLine": 6, "startColumn": 0, "endColumn": 0,
                }],
                "edges": [
                    {"source": file, "target": cols, "kind": "contains"},
                    {"source": file, "target": get, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": get, "referenceName": "a.B::cols",
                    "referenceKind": "references", "line": 5, "column": 0,
                }, {
                    "fromNodeId": get, "referenceName": "x::Y::z",
                    "referenceKind": "references", "line": 6, "column": 0,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn non_mapper_xml_is_only_a_file_node() {
        let source = "<project>\r\n<select id=\"x\">1</select>\u{1F600}</project>";
        assert_eq!(
            run("pom.xml", source),
            json!({
                "nodes": [{
                    "id": "file:26b09b4a96deab05851cfeaf3213b2dc",
                    "kind": "file", "name": "pom.xml", "qualifiedName": "pom.xml",
                    "filePath": "pom.xml", "language": "xml",
                    "startLine": 1, "endLine": 2, "startColumn": 0, "endColumn": 37,
                }],
                "edges": [], "unresolvedReferences": [], "errors": [], "durationMs": 0,
            })
        );
        for source in [
            "",
            "<mapper><select id=\"x\">1</select></mapper>",
            "<sqlMapConfig><select id=\"x\">1</select></sqlMapConfig>",
            "<!-- <mapper namespace=\"N\"> --><select id=\"x\">1</select>",
        ] {
            assert!(statements(&run("a.xml", source)).is_empty(), "{source}");
        }
    }

    #[test]
    fn ibatis_without_namespace() {
        let result = run(
            "s.xml",
            "<mapper><sqlMap><statement id=\"A.b.c\">x</statement>\
             <procedure id=\"p\"><include refid=\"q\"/></procedure></sqlMap>",
        );
        let nodes = &result["nodes"];
        assert_eq!(nodes[1]["id"], "method:75bee1917db4d8c9058a23da2bf8cbcc");
        assert_eq!(nodes[1]["qualifiedName"], "A.b::c");
        assert_eq!(nodes[1]["name"], "c");
        assert_eq!(nodes[1]["signature"], "STATEMENT");
        assert_eq!(nodes[2]["id"], "method:ba9f5faedc9ffe1934a2307a1f6241a4");
        assert_eq!(nodes[2]["qualifiedName"], "p");
        assert_eq!(nodes[2]["docstring"], "");
        assert_eq!(result["unresolvedReferences"][0]["referenceName"], "q");
    }

    #[test]
    fn statement_matching_follows_the_reference() {
        let cases: [(&str, &[(&str, &str)]); 9] = [
            ("<select><select id=\"a\">1</select>", &[]),
            (
                "<insert id=\"no\"><update id=\"u\">1</update>",
                &[("u", "1")],
            ),
            (
                "<select id=\"a\"/><select id=\"b\">1</select>",
                &[("a", "1")],
            ),
            ("<select-x id=\"a\">1</select>", &[("a", "1")]),
            ("<selectKey id=\"a\">1</selectKey>", &[]),
            ("<select id=\"a'>1</select>", &[]),
            ("<statement id=\"a\">1</statement>", &[]),
            ("<select id=\"a\">x < 1 <> y</select>", &[("a", "x y")]),
            // U+FEFF is JavaScript whitespace, U+0085 is not.
            (
                "<select \u{FEFF}id\u{A0}=\u{FEFF}\"a\">\u{85} 1</select>",
                &[("a", "\u{85} 1")],
            ),
        ];
        for (body, expected) in cases {
            assert_eq!(statements(&mapper(body)), expected, "{body}");
        }
    }

    #[test]
    fn same_line_duplicates_have_distinct_ids() {
        let result = mapper("<select id=\"a\">1</select><select id=\"a\">2</select>");
        let nodes = &result["nodes"];
        assert_eq!(nodes[1]["id"], "method:dadb7b699f8b54620cc7fc9dbb2179ca");
        assert_eq!(nodes[2]["id"], "method:1fc3df55f922a4da62744736aa4054ad");
    }

    #[test]
    fn last_refid_in_a_tag_wins() {
        let result = mapper("<select id=\"a\"><include refid=\"p\" x=\"1\" refid=\"q\"/></select>");
        let refs = result["unresolvedReferences"].as_array().unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0]["referenceName"], "N::q");
    }

    #[test]
    fn comments_are_blanked_outside_cdata() {
        assert_eq!(
            strip_comments("a<!-- \u{1F600}\u{E9}\r\n-->b<!x><![CDATA[<!--]]>c<!-- d"),
            format!("a{}\n   b<!x><![CDATA[<!--]]>c      ", " ".repeat(9))
        );
        assert_eq!(strip_comments("<![CDATA[<!-- x -->"), "<![CDATA[<!-- x -->");
        let result = mapper(
            "<!-- <select id=\"dead\">1</select> --><select id=\"live\">2\
             <!-- <include refid=\"c\"/> --></select>",
        );
        assert_eq!(statements(&result), [("live", "2")]);
        assert_eq!(result["unresolvedReferences"], json!([]));
    }

    #[test]
    fn preview_is_limited_in_utf16_units() {
        let fits = format!("{}\u{1F600}", "x".repeat(198));
        assert_eq!(preview(&fits).unwrap(), fits);
        assert_eq!(preview(&format!("{fits}yz")).unwrap(), fits);
        let split = format!("{}\u{1F600}", "x".repeat(199));
        assert!(preview(&split).unwrap_err().starts_with("defer: "));
    }
}
