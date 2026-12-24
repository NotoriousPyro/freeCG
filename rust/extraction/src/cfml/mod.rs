// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/cfml-extractor.ts.
//!
//! Bare-script sources go wholly to `crate::cfscript`. Tag sources are walked
//! with the `cfml` grammar, and `<cfscript>` and `<cfquery>` bodies are handed
//! to the same raw extractor. Any parse error defers the whole file to the
//! TypeScript extractor.
//!
//! Behaviour kept from the reference:
//! - A delegated body keeps the IDs and columns it has relative to the body.
//!   Only its line numbers are moved to file positions.
//! - A component tag's `endColumn` is that of its open tag.

use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};
use tree_sitter::{Node, Parser, Tree};

pub(crate) fn extract(path: &str, source: &str, language: &str) -> Result<Value, String> {
    if !matches!(language, "cfml" | "cfscript") {
        return Err(format!("defer: unsupported CFML language {language}"));
    }
    if is_bare_script(source) {
        return bare_script(path, source, language);
    }
    let tree = parse(crate::cfml_language(), source, "cfml")?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let mut walk = Walk {
        path,
        source,
        language,
        now,
        nodes: Vec::new(),
        edges: Vec::new(),
        refs: Vec::new(),
        errors: Vec::new(),
    };
    walk.program(tree.root_node())?;
    let mut result = json!({"durationMs": 0});
    result["nodes"] = walk.nodes.into();
    result["edges"] = walk.edges.into();
    result["unresolvedReferences"] = walk.refs.into();
    result["errors"] = walk.errors.into();
    Ok(result)
}

fn parse(grammar: tree_sitter::Language, source: &str, dialect: &str) -> Result<Tree, String> {
    let mut parser = Parser::new();
    parser.set_language(&grammar).map_err(|e| e.to_string())?;
    let tree = parser
        .parse(source, None)
        .ok_or("defer: parser cancelled")?;
    if codegraph_kernel::rejects(tree.root_node()) {
        return Err(format!("defer: malformed {dialect} source"));
    }
    Ok(tree)
}

/// JavaScript's `trim`.
fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

/// Whether the first real token is something other than `<`.
fn is_bare_script(source: &str) -> bool {
    let mut rest = source;
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\n', '\r', '\u{FEFF}']);
        if let Some(comment) = rest.strip_prefix("//") {
            rest = comment.split_once('\n').map_or("", |(_, after)| after);
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = comment.split_once("*/").map_or("", |(_, after)| after);
        } else {
            return !rest.starts_with('<');
        }
    }
}

fn file_name(path: &str) -> &str {
    match path.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => path,
    }
}

fn component_name(path: &str) -> &str {
    let name = file_name(path);
    match name.rsplit_once('.') {
        Some((stem, ext))
            if ["cfc", "cfm", "cfs"]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known)) =>
        {
            stem
        }
        _ => name,
    }
}

fn node_id(path: &str, kind: &str, name: &str, line: usize) -> String {
    let digest = Sha256::digest(format!("{path}:{kind}:{name}:{line}"));
    let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{kind}:{hex}")
}

/// Take one array out of a raw extraction result.
fn take(result: &mut Value, key: &str) -> Result<Vec<Value>, String> {
    match result.get_mut(key).map(Value::take) {
        Some(Value::Array(items)) => Ok(*items),
        _ => Err(format!("cfscript result has no {key} array")),
    }
}

/// Move a line number from body to file position. Absent and zero stay.
fn shift(item: &mut Value, key: &str, lines: u64) {
    if let Some(line) = item[key].as_u64().filter(|line| *line != 0) {
        item[key] = (line + lines).into();
    }
}

fn bare_script(path: &str, source: &str, language: &str) -> Result<Value, String> {
    let tree = parse(crate::cfscript_language(), source, "cfscript")?;
    let mut result = crate::cfscript::extract(path, source, "cfscript", tree.root_node())?;
    stamp(&mut result, path, language)?;
    Ok(result)
}

/// Set the file's language, and name the anonymous component after the file.
fn stamp(result: &mut Value, path: &str, language: &str) -> Result<(), String> {
    let component = component_name(path);
    let mut nodes = take(result, "nodes")?;
    for node in &mut nodes {
        node["language"] = language.into();
        let anonymous = node["name"] == "<anonymous>"
            && matches!(node["kind"].as_str(), Some("class" | "interface"));
        if anonymous {
            node["name"] = component.into();
            node["qualifiedName"] = format!("{path}::{component}").into();
            continue;
        }
        let renamed = node["qualifiedName"].as_str().and_then(|qualified| {
            let rest = qualified.strip_prefix("<anonymous>")?;
            (rest.is_empty() || rest.starts_with("::")).then(|| format!("{component}{rest}"))
        });
        if let Some(renamed) = renamed {
            node["qualifiedName"] = renamed.into();
        }
    }
    let mut refs = take(result, "unresolvedReferences")?;
    for reference in &mut refs {
        reference["language"] = language.into();
    }
    result["nodes"] = nodes.into();
    result["unresolvedReferences"] = refs.into();
    Ok(())
}

struct Walk<'a> {
    path: &'a str,
    source: &'a str,
    language: &'a str,
    now: u64,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
    errors: Vec<Value>,
}

/// The component that encloses a tag.
#[derive(Clone, Copy)]
struct Scope<'a> {
    id: &'a str,
    class: Option<&'a str>,
}

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named(node).into_iter().find(|c| c.kind() == kind)
}

impl<'a> Walk<'a> {
    fn text(&self, node: Node) -> &'a str {
        &self.source[node.byte_range()]
    }

    /// UTF-16 column of a position given as a byte offset and byte column.
    fn column(&self, offset: usize, bytes: usize) -> usize {
        self.source
            .get(offset.saturating_sub(bytes)..offset)
            .map_or(bytes, |text| text.encode_utf16().count())
    }

    fn start_column(&self, node: Node) -> usize {
        self.column(node.start_byte(), node.start_position().column)
    }

    fn end_column(&self, node: Node) -> usize {
        self.column(node.end_byte(), node.end_position().column)
    }

    /// A node that starts and ends where the tag does.
    fn symbol(&self, tag: Node, kind: &str, name: &str, qualified: String) -> (String, Value) {
        let line = tag.start_position().row + 1;
        let id = node_id(self.path, kind, name, line);
        let node = json!({
            "id": id, "kind": kind, "name": name, "qualifiedName": qualified,
            "filePath": self.path, "language": self.language, "updatedAt": self.now,
            "startLine": line, "endLine": tag.end_position().row + 1,
            "startColumn": self.start_column(tag), "endColumn": self.end_column(tag),
        });
        (id, node)
    }

    fn contains(&mut self, source: &str, target: &str) {
        self.edges
            .push(json!({"source": source, "target": target, "kind": "contains"}));
    }

    fn program(&mut self, root: Node) -> Result<(), String> {
        let lines: Vec<&str> = self.source.split('\n').collect();
        let file_id = node_id(self.path, "file", self.path, 1);
        self.nodes.push(json!({
            "id": file_id, "kind": "file", "name": file_name(self.path),
            "qualifiedName": self.path, "filePath": self.path,
            "language": self.language, "updatedAt": self.now,
            "startLine": 1, "endLine": lines.len(), "startColumn": 0,
            "endColumn": lines[lines.len() - 1].encode_utf16().count(),
        }));
        let file = Scope {
            id: &file_id,
            class: None,
        };
        let mut next = root.named_child(0);
        while let Some(tag) = next {
            let last = match tag.kind() {
                "cf_component_open_tag" => self.component(tag, &file_id)?,
                "cf_function_tag" => {
                    self.function(tag, file)?;
                    tag
                }
                _ => {
                    self.body(tag, file)?;
                    tag
                }
            };
            next = last.next_sibling();
        }
        Ok(())
    }

    /// The body of a component follows its open tag as siblings. Returns the
    /// last sibling consumed.
    fn component<'t>(&mut self, open: Node<'t>, file_id: &str) -> Result<Node<'t>, String> {
        let name = self
            .attribute(open, "name")
            .unwrap_or_else(|| component_name(self.path));
        let (id, mut class) = self.symbol(open, "class", name, format!("{}::{name}", self.path));
        class["isExported"] = true.into();
        // `endLine` is replaced below, once the last sibling is known.
        let index = self.nodes.len();
        self.nodes.push(class);
        self.contains(file_id, &id);

        let line = open.start_position().row + 1;
        let column = self.start_column(open);
        let extends = self.attribute(open, "extends").filter(|v| !v.is_empty());
        let implements = self.attribute(open, "implements").unwrap_or_default();
        let parents = extends.map(|parent| (parent, "extends")).into_iter().chain(
            implements
                .split(',')
                .map(trim)
                .filter(|v| !v.is_empty())
                .map(|interface| (interface, "implements")),
        );
        for (parent, kind) in parents {
            self.refs.push(json!({
                "fromNodeId": id, "referenceName": parent, "referenceKind": kind,
                "filePath": self.path, "line": line, "column": column,
                "language": self.language,
            }));
        }

        let scope = Scope {
            id: &id,
            class: Some(name),
        };
        let mut last = open;
        while let Some(sibling) = last.next_sibling() {
            last = sibling;
            match sibling.kind() {
                "cf_component_close_tag" => break,
                "cf_function_tag" => self.function(sibling, scope)?,
                _ => self.body(sibling, scope)?,
            }
        }
        self.nodes[index]["endLine"] = (last.end_position().row + 1).into();
        Ok(last)
    }

    fn function(&mut self, tag: Node, owner: Scope) -> Result<(), String> {
        let Some(name) = self.attribute(tag, "name").filter(|v| !v.is_empty()) else {
            return Ok(());
        };
        let kind = if owner.class.is_some() {
            "method"
        } else {
            "function"
        };
        let qualified = format!("{}::{name}", owner.class.unwrap_or(self.path));
        let (id, mut node) = self.symbol(tag, kind, name, qualified);
        match self.attribute(tag, "access") {
            Some("private") => node["visibility"] = "private".into(),
            Some("package") => node["visibility"] = "internal".into(),
            Some(access) if !access.is_empty() => node["visibility"] = "public".into(),
            _ => {}
        }
        if let Some(return_type) = self.attribute(tag, "returntype") {
            node["returnType"] = return_type.into();
        }
        self.nodes.push(node);
        self.contains(owner.id, &id);
        // Script inside a function stays `function`, so no class scope.
        let inside = Scope {
            id: &id,
            class: None,
        };
        for inner in named(tag) {
            if inner.kind() != "cf_function_tag" {
                self.body(inner, inside)?;
            }
        }
        Ok(())
    }

    /// Delegate every script and query tag at or below `node`, in source order,
    /// without entering nested functions.
    fn body(&mut self, node: Node, scope: Scope) -> Result<(), String> {
        let mut stack = vec![node];
        while let Some(node) = stack.pop() {
            match node.kind() {
                "cf_script_tag" => self.script(node, scope)?,
                "cf_query_tag" => self.query(node, scope.id)?,
                _ => stack.extend(
                    named(node)
                        .into_iter()
                        .rev()
                        .filter(|c| c.kind() != "cf_function_tag"),
                ),
            }
        }
        Ok(())
    }

    fn script(&mut self, tag: Node, scope: Scope) -> Result<(), String> {
        let Some(content) = child(tag, "cf_script_content") else {
            return Ok(());
        };
        let inner = self.text(content);
        let tree = parse(crate::cfscript_language(), inner, "cfscript")?;
        let result = crate::cfscript::extract(self.path, inner, "cfscript", tree.root_node())?;
        self.merge_script(result, content.start_position().row as u64, scope)
    }

    fn query(&mut self, tag: Node, parent: &str) -> Result<(), String> {
        let Some(content) = child(tag, "cf_query_content") else {
            return Ok(());
        };
        let sql = self.text(content);
        let tree = parse(crate::cfquery_language(), sql, "cfquery")?;
        let mut result = crate::cfscript::extract(self.path, sql, "cfquery", tree.root_node())?;
        let nodes = take(&mut result, "nodes")?;
        let file = nodes.iter().find(|n| n["kind"] == "file");
        let file_id = file.and_then(|n| n["id"].as_str());
        self.merge_refs(
            &mut result,
            content.start_position().row as u64,
            file_id,
            parent,
        )
    }

    /// Add a body's symbols under `scope`, dropping the body's own file node.
    fn merge_script(&mut self, mut result: Value, lines: u64, scope: Scope) -> Result<(), String> {
        let nodes = take(&mut result, "nodes")?;
        let edges = take(&mut result, "edges")?;
        let file_id = nodes
            .iter()
            .find(|n| n["kind"] == "file")
            .and_then(|n| n["id"].as_str())
            .map(str::to_owned);
        let file_id = file_id.as_deref();
        let is_file = |end: &Value| file_id.is_some_and(|id| end == id);
        let top_level: HashSet<&str> = edges
            .iter()
            .filter(|e| e["kind"] == "contains" && is_file(&e["source"]))
            .filter_map(|e| e["target"].as_str())
            .collect();
        for mut node in nodes {
            if node["kind"] == "file" {
                continue;
            }
            shift_position(&mut node, "startLine", lines);
            shift_position(&mut node, "endLine", lines);
            node["language"] = self.language.into();
            let id = node["id"].as_str().unwrap_or_default().to_owned();
            if let Some(class) = scope.class {
                if node["kind"] == "function" && top_level.contains(id.as_str()) {
                    node["kind"] = "method".into();
                }
                let qualified = node["qualifiedName"].as_str().unwrap_or_default();
                node["qualifiedName"] = format!("{class}::{qualified}").into();
            }
            self.nodes.push(node);
            self.contains(scope.id, &id);
        }
        for mut edge in edges.iter().cloned() {
            if is_file(&edge["source"]) || is_file(&edge["target"]) {
                continue;
            }
            shift(&mut edge, "line", lines);
            self.edges.push(edge);
        }
        self.merge_refs(&mut result, lines, file_id, scope.id)
    }

    /// Move references and errors to file positions. References owned by the
    /// body's file belong to the enclosing symbol.
    fn merge_refs(
        &mut self,
        result: &mut Value,
        lines: u64,
        file_id: Option<&str>,
        parent: &str,
    ) -> Result<(), String> {
        for mut reference in take(result, "unresolvedReferences")? {
            shift_position(&mut reference, "line", lines);
            reference["filePath"] = self.path.into();
            reference["language"] = self.language.into();
            let unowned = reference["fromNodeId"]
                .as_str()
                .is_none_or(|from| from.is_empty() || Some(from) == file_id);
            if unowned {
                reference["fromNodeId"] = parent.into();
            }
            self.refs.push(reference);
        }
        for mut error in take(result, "errors")? {
            shift(&mut error, "line", lines);
            self.errors.push(error);
        }
        Ok(())
    }

    /// An attribute's value by case-insensitive name. An attribute without a
    /// value reads as empty.
    fn attribute(&self, tag: Node, wanted: &str) -> Option<&'a str> {
        let mut attributes = Vec::new();
        for inner in named(tag) {
            match inner.kind() {
                "cf_attribute" => attributes.push(inner),
                "cf_tag_attributes" => attributes.extend(
                    named(inner)
                        .into_iter()
                        .filter(|a| a.kind() == "cf_attribute"),
                ),
                _ => {}
            }
        }
        let found = attributes.into_iter().find(|&attribute| {
            child(attribute, "cf_attribute_name")
                .is_some_and(|name| self.text(name).eq_ignore_ascii_case(wanted))
        })?;
        let value = named(found)
            .into_iter()
            .find(|c| matches!(c.kind(), "quoted_cf_attribute_value" | "cf_attribute_value"))
            .and_then(|wrapper| child(wrapper, "attribute_value"));
        Some(value.map_or("", |value| self.text(value)))
    }
}

/// Move a required position, where zero is a real value.
fn shift_position(item: &mut Value, key: &str, lines: u64) {
    if let Some(line) = item[key].as_u64() {
        item[key] = (line + lines).into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes<'v>(result: &'v Value, kind: &str) -> Vec<&'v Value> {
        result["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|n| n["kind"] == kind)
            .collect()
    }

    fn named_node<'v>(result: &'v Value, name: &str) -> &'v Value {
        result["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == name)
            .unwrap()
    }

    fn reference<'v>(result: &'v Value, name: &str) -> &'v Value {
        result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["referenceName"] == name)
            .unwrap()
    }

    #[test]
    fn sniffs_the_first_token() {
        assert!(is_bare_script("component {}"));
        assert!(is_bare_script(""));
        assert!(is_bare_script("\u{FEFF}// <x>\n/* < */ component {}"));
        assert!(is_bare_script("/* unterminated <"));
        assert!(!is_bare_script("\u{FEFF} <cfcomponent>"));
        assert!(!is_bare_script("// c\r\n<cfif>"));
    }

    #[test]
    fn names_components_from_paths() {
        assert_eq!(component_name("a/b/User.CFC"), "User");
        assert_eq!(component_name("a\\b\\page.cfm"), "page");
        assert_eq!(component_name("x.txt"), "x.txt");
    }

    #[test]
    fn stamps_and_renames_raw_script_results() {
        let mut result = json!({
            "nodes": [
                {"kind": "class", "name": "<anonymous>", "qualifiedName": "<anonymous>"},
                {"kind": "method", "name": "save", "qualifiedName": "<anonymous>::save"},
                {"kind": "function", "name": "<anonymous>", "qualifiedName": "f::<anonymous>"},
            ],
            "unresolvedReferences": [{"referenceName": "a"}],
        });
        stamp(&mut result, "s/User.cfc", "cfml").unwrap();
        assert_eq!(result["nodes"][0]["name"], "User");
        assert_eq!(result["nodes"][0]["qualifiedName"], "s/User.cfc::User");
        assert_eq!(result["nodes"][1]["qualifiedName"], "User::save");
        assert_eq!(result["nodes"][2]["qualifiedName"], "f::<anonymous>");
        assert_eq!(result["nodes"][2]["language"], "cfml");
        assert_eq!(result["unresolvedReferences"][0]["language"], "cfml");
    }

    #[test]
    fn merges_a_script_body_into_its_component() {
        let mut walk = Walk {
            path: "M.cfc",
            source: "",
            language: "cfml",
            now: 0,
            nodes: Vec::new(),
            edges: Vec::new(),
            refs: Vec::new(),
            errors: Vec::new(),
        };
        let raw = json!({
            "nodes": [
                {"id": "file:M.cfc", "kind": "file"},
                {"id": "f", "kind": "function", "qualifiedName": "go",
                 "startLine": 2, "endLine": 3},
            ],
            "edges": [{"source": "file:M.cfc", "target": "f", "kind": "contains"}],
            "unresolvedReferences": [{"fromNodeId": "file:M.cfc", "line": 4}],
            "errors": [],
        });
        let scope = Scope {
            id: "c",
            class: Some("M"),
        };
        walk.merge_script(raw, 10, scope).unwrap();
        assert_eq!(walk.nodes.len(), 1);
        assert_eq!(walk.nodes[0]["kind"], "method");
        assert_eq!(walk.nodes[0]["qualifiedName"], "M::go");
        assert_eq!(walk.nodes[0]["startLine"], 12);
        assert_eq!(
            walk.edges,
            [json!({"source": "c", "target": "f", "kind": "contains"})]
        );
        assert_eq!(walk.refs[0]["fromNodeId"], "c");
        assert_eq!(walk.refs[0]["line"], 14);
    }

    #[test]
    fn extracts_component_and_function_tags() {
        let source = "<cfcomponent extends=\"Base\" implements=\"IFoo, IBar\">\n\
            <cffunction name=\"getName\" access=\"public\" returntype=\"string\">\n\
            <cfreturn this.name>\n</cffunction>\n\
            <cffunction name=doWork access=private>\n\
            <cfscript>\nhelper();\n</cfscript>\n</cffunction>\n</cfcomponent>\n";
        let result = extract("TagStyle.cfc", source, "cfml").unwrap();
        assert_eq!(nodes(&result, "file").len(), 1);
        assert_eq!(nodes(&result, "method").len(), 2);
        let class = named_node(&result, "TagStyle");
        assert_eq!(class["endLine"], 10);
        assert_eq!(named_node(&result, "getName")["visibility"], "public");
        assert_eq!(named_node(&result, "getName")["returnType"], "string");
        let work = named_node(&result, "doWork");
        assert_eq!(work["visibility"], "private");
        assert_eq!(reference(&result, "helper")["fromNodeId"], work["id"]);
        assert_eq!(reference(&result, "helper")["line"], 7);
        for parent in ["Base", "IFoo", "IBar"] {
            assert_eq!(reference(&result, parent)["fromNodeId"], class["id"]);
        }
    }

    #[test]
    fn separates_component_script_from_function_script() {
        let source = "<cfcomponent>\n<cfscript>\nfunction configure() {}\n</cfscript>\n\
            <cffunction name=\"outer\">\n<cfscript>\nfunction inner() {}\n</cfscript>\n\
            </cffunction>\n</cfcomponent>\n";
        let result = extract("M.cfc", source, "cfml").unwrap();
        assert_eq!(named_node(&result, "configure")["kind"], "method");
        assert_eq!(
            named_node(&result, "configure")["qualifiedName"],
            "M::configure"
        );
        assert_eq!(named_node(&result, "inner")["kind"], "function");
    }

    #[test]
    fn attributes_query_calls_to_the_method() {
        let source = "<cfcomponent>\n<cffunction name=\"users\">\n<cfquery name=\"q\">\n\
            SELECT 1 WHERE owner = #currentUser()#\n</cfquery>\n</cffunction>\n</cfcomponent>\n";
        let result = extract("Q.cfc", source, "cfml").unwrap();
        assert_eq!(
            reference(&result, "currentUser")["fromNodeId"],
            named_node(&result, "users")["id"]
        );
    }

    #[test]
    fn renames_a_bare_component() {
        let source = "\u{FEFF}component {\n  function ping() { return 1; }\n}\n";
        let result = extract("Ping.cfc", source, "cfml").unwrap();
        assert_eq!(nodes(&result, "class")[0]["name"], "Ping");
        assert_eq!(named_node(&result, "ping")["qualifiedName"], "Ping::ping");
    }

    #[test]
    fn defers_malformed_script() {
        let error = extract("Bad.cfc", "component { function (", "cfml").unwrap_err();
        assert!(error.starts_with("defer:"), "{error}");
    }
}
