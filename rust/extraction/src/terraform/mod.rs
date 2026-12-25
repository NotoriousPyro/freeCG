// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native port of SpannerCG's src/extraction/languages/terraform.ts, together with the
//! parts of SpannerCG's src/extraction/tree-sitter.ts that drive it.
//!
//! Output matches `decode::decode`, including `updatedAt`. Columns are UTF-16
//! code units. Every search is breadth first, as in the reference, because
//! that order decides the order of the references.
//!
//! The grammar gives every construct the node type `block`, told apart by its
//! first identifier. References containing `:` cross a module boundary and are
//! understood only by the Terraform resolver.

use crate::trees::Fields;
use crate::value::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};
use tree_sitter::Node;

/// Heads that never name a project symbol: iterators, meta-arguments,
/// built-in objects and literals.
const BUILTINS: [&str; 8] = [
    "each",
    "count",
    "self",
    "path",
    "terraform",
    "null",
    "true",
    "false",
];

/// Module attributes that configure the call instead of setting an input.
/// `source` is handled before this list is consulted.
const MODULE_META_ARGS: [&str; 5] = ["version", "count", "for_each", "providers", "depends_on"];

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.named_children(&mut node.walk()).collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).find(|c| c.kind() == kind);
    found
}

fn attributes<'t>(body: Node<'t>) -> impl Iterator<Item = Node<'t>> {
    named(body).into_iter().filter(|c| c.kind() == "attribute")
}

/// First `string_lit` at or below a node, breadth first.
fn find_string(node: Node<'_>) -> Option<Node<'_>> {
    let mut queue = VecDeque::from([node]);
    while let Some(node) = queue.pop_front() {
        if node.kind() == "string_lit" {
            return Some(node);
        }
        queue.extend(named(node));
    }
    None
}

struct Declaration {
    kind: &'static str,
    name: String,
    qualified: String,
    signature: String,
}

/// The symbol a block declares. Missing and empty labels are equivalent.
fn describe(block: &str, labels: &[&str]) -> Option<Declaration> {
    let label = |at: usize| labels.get(at).copied().filter(|l| !l.is_empty());
    let first = label(0)?;
    let (kind, prefix) = match block {
        "resource" | "data" => {
            let second = label(1)?;
            let name = format!("{first}.{second}");
            return Some(Declaration {
                kind: "class",
                qualified: match block {
                    "data" => format!("data.{name}"),
                    _ => name.clone(),
                },
                name,
                signature: format!("{block} \"{first}\" \"{second}\""),
            });
        }
        "module" => ("module", "module"),
        "variable" => ("variable", "var"),
        "output" => ("variable", "output"),
        "provider" => ("namespace", "provider"),
        _ => return None,
    };
    Some(Declaration {
        kind,
        name: first.into(),
        qualified: format!("{prefix}.{first}"),
        signature: format!("{block} \"{first}\""),
    })
}

/// Reference names for a dotted chain, `head` followed by `attrs`.
fn qualify(head: &str, attrs: &[&str]) -> Vec<String> {
    let attr = |at: usize| attrs.get(at).copied().filter(|a| !a.is_empty());
    let Some(first) = attr(0) else {
        return Vec::new();
    };
    match head {
        "module" => {
            let mut names = vec![format!("module.{first}")];
            if let Some(output) = attr(1) {
                names.push(format!("module.{first}:output.{output}"));
                // Remote-state modules expose another component's outputs.
                if let ("outputs", Some(remote)) = (output, attr(2)) {
                    names.push(format!("module.{first}:remote-output.{remote}"));
                }
            }
            names
        }
        "data" => attr(1)
            .map(|second| format!("data.{first}.{second}"))
            .into_iter()
            .collect(),
        // Variables, locals and managed resources.
        _ => vec![format!("{head}.{first}")],
    }
}

struct Extractor<'a> {
    path: &'a str,
    source: &'a str,
    ascii: bool,
    now: u64,
    file_id: String,
    nodes: Vec<Value>,
    edges: Vec<Value>,
    refs: Vec<Value>,
}

impl<'a> Extractor<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    /// UTF-16 column of a byte offset, given its column in bytes.
    fn column(&self, offset: usize, bytes: usize) -> usize {
        if self.ascii {
            return bytes;
        }
        self.source
            .get(offset.saturating_sub(bytes)..offset)
            .map_or(bytes, |text| text.encode_utf16().count())
    }

    fn start_column(&self, node: Node<'_>) -> usize {
        self.column(node.start_byte(), node.start_position().column)
    }

    /// Contents of a `string_lit`. An empty string has no `template_literal`.
    fn string(&self, node: Node<'_>) -> &'a str {
        child(node, "template_literal").map_or("", |literal| self.text(literal))
    }

    fn identifier(&self, node: Node<'_>) -> Option<&'a str> {
        child(node, "identifier").map(|id| self.text(id))
    }

    /// First direct attribute of a body with this name.
    fn attribute<'t>(&self, body: Node<'t>, name: &str) -> Option<Node<'t>> {
        attributes(body).find(|attr| self.identifier(*attr) == Some(name))
    }

    /// Block type and labels, or `None` for a malformed block.
    fn header(&self, block: Node<'_>) -> Option<(&'a str, Vec<&'a str>)> {
        let mut children = named(block).into_iter();
        let first = children.next().filter(|c| c.kind() == "identifier")?;
        let labels = children
            .map_while(|c| match c.kind() {
                "string_lit" => Some(self.string(c)),
                "identifier" => Some(self.text(c)),
                _ => None,
            })
            .collect();
        Some((self.text(first), labels))
    }

    fn reference(&mut self, from: &str, name: String, kind: &str, at: Node<'_>) {
        self.refs.push(json!({
            "fromNodeId": from, "referenceName": name, "referenceKind": kind,
            "line": at.start_position().row + 1, "column": self.start_column(at),
        }));
    }

    /// Add a symbol contained by the file. Nothing here nests deeper.
    fn declare(
        &mut self,
        decl: &Declaration,
        node: Node<'_>,
        exported: Option<bool>,
    ) -> Option<String> {
        if decl.name.is_empty() {
            return None;
        }
        let (start, end) = (node.start_position(), node.end_position());
        let line = start.row + 1;
        let digest = Sha256::digest(format!("{}:{}:{}:{line}", self.path, decl.kind, decl.name));
        let hex: String = digest[..16].iter().map(|b| format!("{b:02x}")).collect();
        let id = format!("{}:{hex}", decl.kind);
        let mut value = json!({
            "id": id, "kind": decl.kind, "name": decl.name,
            "qualifiedName": decl.qualified, "signature": decl.signature,
            "filePath": self.path, "language": "terraform", "updatedAt": self.now,
            "startLine": line, "endLine": end.row + 1,
            "startColumn": self.start_column(node),
            "endColumn": self.column(node.end_byte(), end.column),
        });
        if let Some(exported) = exported {
            value["isExported"] = exported.into();
        }
        self.nodes.push(value);
        self.edges
            .push(json!({"source": self.file_id, "target": id, "kind": "contains"}));
        Some(id)
    }

    /// Reference every dotted name in an expression. `scoped` keeps the names
    /// that cross a module boundary.
    fn expression(&mut self, expr: Node<'_>, from: &str, scoped: bool) {
        let mut queue = VecDeque::from([expr]);
        while let Some(node) = queue.pop_front() {
            if node.kind() == "variable_expr" {
                for name in self.chain(node) {
                    if scoped || !name.contains(':') {
                        self.reference(from, name, "references", node);
                    }
                }
            }
            queue.extend(named(node));
        }
    }

    /// The accessors of a `variable_expr` are its following siblings.
    fn chain(&self, variable: Node<'_>) -> Vec<String> {
        let Some(head) = self.identifier(variable) else {
            return Vec::new();
        };
        if BUILTINS.contains(&head) {
            return Vec::new();
        }
        let mut attrs = Vec::new();
        let mut next = variable.next_named_sibling();
        while let Some(node) = next {
            match node.kind() {
                "get_attr" => match self.identifier(node) {
                    Some(attr) => attrs.push(attr),
                    None => break,
                },
                // Indexes and splats add no segment.
                "index" | "new_index" | "legacy_index" | "splat" | "attr_splat" | "full_splat" => {}
                _ => break,
            }
            next = node.next_named_sibling();
        }
        qualify(head, &attrs)
    }

    /// Reference every expression below a body, except in direct attributes
    /// named `skip`.
    fn body(&mut self, body: Node<'_>, from: &str, scoped: bool, skip: Option<&str>) {
        let mut queue: VecDeque<_> = named(body)
            .into_iter()
            .filter(|c| skip.is_none() || c.kind() != "attribute" || self.identifier(*c) != skip)
            .collect();
        while let Some(node) = queue.pop_front() {
            if node.kind() == "expression" {
                self.expression(node, from, scoped);
            } else {
                queue.extend(named(node));
            }
        }
    }

    fn locals(&mut self, body: Node<'_>) {
        for attr in attributes(body) {
            let Some(name) = self.identifier(attr) else {
                continue;
            };
            let qualified = format!("local.{name}");
            let decl = Declaration {
                kind: "constant",
                name: name.into(),
                signature: qualified.clone(),
                qualified,
            };
            let Some(id) = self.declare(&decl, attr, None) else {
                continue;
            };
            if let Some(expr) = child(attr, "expression") {
                self.expression(expr, &id, true);
            }
        }
    }

    /// Provider configuration address such as `aws` or `aws.east`. Anything
    /// more complex is dynamic and gives `None`.
    fn provider(&self, expr: Node<'_>) -> Option<String> {
        let mut queue = VecDeque::from([expr]);
        while let Some(node) = queue.pop_front() {
            match node.kind() {
                "variable_expr" => {
                    let head = self.identifier(node)?;
                    let Some(next) = node.next_named_sibling() else {
                        return Some(head.to_string()).filter(|h| !h.is_empty());
                    };
                    if next.kind() != "get_attr" {
                        return None;
                    }
                    let alias = self.identifier(next)?;
                    return match next.next_named_sibling() {
                        Some(_) => None,
                        None => Some(format!("{head}.{alias}")),
                    };
                }
                "function_call" | "conditional" | "for_expr" => return None,
                _ => queue.extend(named(node)),
            }
        }
        None
    }

    /// `provider = aws.east` in a resource or data block.
    fn provider_selection(&mut self, body: Node<'_>, from: &str) {
        let Some(attr) = self.attribute(body, "provider") else {
            return;
        };
        if let Some(name) = child(attr, "expression").and_then(|expr| self.provider(expr)) {
            self.reference(from, format!("provider.{name}"), "references", attr);
        }
    }

    /// `providers = { aws = aws.east }` in a module block. Keys name the
    /// child's requirements, so only values are references.
    fn module_providers(&mut self, body: Node<'_>, from: &str) {
        let mut queue: VecDeque<_> = self.attribute(body, "providers").into_iter().collect();
        while let Some(node) = queue.pop_front() {
            if node.kind() != "object_elem" {
                queue.extend(named(node));
                continue;
            }
            let value = node.field("val");
            if let Some(name) = value.and_then(|value| self.provider(value)) {
                self.reference(from, format!("provider.{name}"), "references", node);
            }
        }
    }

    /// Link a module call to its source directory, when that is a relative
    /// path, and to each input variable it sets.
    fn module_wiring(&mut self, module: &str, block: Node<'_>, body: Node<'_>, from: &str) {
        for attr in attributes(body) {
            let Some(name) = self.identifier(attr) else {
                continue;
            };
            if name == "source" {
                let source = child(attr, "expression")
                    .and_then(find_string)
                    .map_or("", |literal| self.string(literal));
                if source.starts_with("./") || source.starts_with("../") {
                    self.reference(from, format!("module.{module}:file"), "imports", block);
                }
            } else if !MODULE_META_ARGS.contains(&name) {
                let name = format!("module.{module}:var.{name}");
                self.reference(from, name, "references", attr);
            }
        }
    }

    /// Handle a block. False leaves its children to the walk.
    fn block(&mut self, node: Node<'_>) -> bool {
        let Some((block, labels)) = self.header(node) else {
            return false;
        };
        let body = child(node, "body");
        if labels.is_empty() {
            match block {
                "locals" => {
                    if let Some(body) = body {
                        self.locals(body);
                    }
                    return true;
                }
                "terraform" => return true,
                // These declare nothing, so the file owns their references.
                // Module chains in state migrations address resources inside
                // a module, not outputs.
                "moved" | "import" | "removed" | "assert" => {
                    if let Some(body) = body {
                        let file = self.file_id.clone();
                        self.body(body, &file, false, None);
                    }
                    return true;
                }
                _ => {}
            }
        }
        let Some(mut decl) = describe(block, &labels) else {
            return false;
        };
        if block == "provider" {
            // Resources select an aliased configuration as `aws.east`.
            let alias = body
                .and_then(|body| self.attribute(body, "alias"))
                .and_then(|attr| child(attr, "expression"))
                .and_then(find_string)
                .map_or("", |literal| self.string(literal));
            if !alias.is_empty() {
                let provider = labels[0];
                decl.name = format!("{provider}.{alias}");
                decl.qualified = format!("provider.{provider}.{alias}");
                decl.signature = format!("provider \"{provider}\" alias=\"{alias}\"");
            }
        }
        let exported = Some(decl.kind == "variable");
        let (Some(id), Some(body)) = (self.declare(&decl, node, exported), body) else {
            return true;
        };
        match block {
            "resource" | "data" => {
                self.provider_selection(body, &id);
                self.body(body, &id, true, Some("provider"));
            }
            "module" => {
                self.module_providers(body, &id);
                self.body(body, &id, true, Some("providers"));
                self.module_wiring(labels[0], node, body, &id);
            }
            _ => self.body(body, &id, true, None),
        }
        true
    }

    /// Preorder walk with an explicit stack, so nesting cannot overflow ours.
    /// Each entry carries the kinds of its parent and grandparent.
    fn walk(&mut self, root: Node<'_>) {
        let tfvars = self.path.ends_with(".tfvars");
        let mut stack = vec![(root, "", "")];
        while let Some((node, parent, grandparent)) = stack.pop() {
            let kind = node.kind();
            if kind == "block" && self.block(node) {
                continue;
            }
            // Each top-level assignment sets a variable of the root module.
            if tfvars && (kind, parent, grandparent) == ("attribute", "body", "config_file") {
                if let Some(name) = self.identifier(node) {
                    let file = self.file_id.clone();
                    self.reference(&file, format!("var.{name}"), "references", node);
                }
                continue;
            }
            stack.extend(named(node).into_iter().rev().map(|c| (c, kind, parent)));
        }
    }
}

/// Extract a file whose tree `root` was parsed from exactly `source`.
pub fn extract(path: &str, source: &str, root: Node<'_>) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let file_id = format!("file:{path}");
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let file = json!({
        "id": file_id, "kind": "file", "name": name, "qualifiedName": path,
        "filePath": path, "language": "terraform", "updatedAt": now,
        "startLine": 1, "endLine": source.split('\n').count(),
        "startColumn": 0, "endColumn": 0, "isExported": false,
    });
    let mut extractor = Extractor {
        path,
        source,
        ascii: source.is_ascii(),
        now,
        file_id,
        nodes: vec![file],
        edges: Vec::new(),
        refs: Vec::new(),
    };
    extractor.walk(root);

    let mut result = json!({"errors": [], "durationMs": 0});
    result["nodes"] = extractor.nodes.into();
    result["edges"] = extractor.edges.into();
    result["unresolvedReferences"] = extractor.refs.into();
    Ok(result)
}

// Expected values, IDs included, were taken from the TypeScript extractor.
// Parsing goes through `crate::extract`, which owns the grammar.
#[cfg(test)]
mod tests {
    use super::*;

    /// Extract and drop the wall-clock field after checking it is there.
    fn run(path: &str, source: &str) -> Value {
        let mut result = crate::extract(path, "terraform", source).unwrap();
        for node in result["nodes"].as_array_mut().unwrap() {
            let updated = node.as_object_mut().unwrap().remove("updatedAt");
            assert!(updated.unwrap().is_u64());
        }
        result
    }

    /// Assert the qualified names declared, all contained by the file, and
    /// `owner name line column` for each reference in order.
    fn check(path: &str, source: &str, symbols: &[&str], references: &[&str]) {
        let result = run(path, source);
        let nodes = result["nodes"].as_array().unwrap();
        let owner = |id: &Value| {
            let node = nodes.iter().find(|n| &n["id"] == id).unwrap();
            match node["kind"].as_str().unwrap() {
                "file" => "file",
                _ => node["qualifiedName"].as_str().unwrap(),
            }
        };
        let found: Vec<_> = result["edges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                assert_eq!(owner(&e["source"]), "file");
                owner(&e["target"])
            })
            .collect();
        assert_eq!(found, symbols, "{source}");
        assert_eq!(nodes.len(), symbols.len() + 1, "{source}");
        let found: Vec<_> = result["unresolvedReferences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let name = r["referenceName"].as_str().unwrap();
                let kind = match name.ends_with(":file") {
                    true => "imports",
                    false => "references",
                };
                assert_eq!(r["referenceKind"], kind, "{name}");
                let from = owner(&r["fromNodeId"]);
                format!("{from} {name} {} {}", r["line"], r["column"])
            })
            .collect();
        assert_eq!(found, references, "{source}");
    }

    #[test]
    fn exact_shape_ids_and_utf16_columns() {
        let file = "file:m/main.tf";
        let a = "variable:f178c13da0ba80fac29d03a782a2f845";
        let b = "constant:7feaeb7344c1b03821d879a98afe1300";
        assert_eq!(
            run(
                "m/main.tf",
                "variable \"a\" {}\r\nlocals { /* \u{1F600} */ b = \"\u{E9}${var.a}\" }\n"
            ),
            json!({
                "nodes": [{
                    "id": file, "kind": "file", "name": "main.tf", "qualifiedName": "m/main.tf",
                    "filePath": "m/main.tf", "language": "terraform", "isExported": false,
                    "startLine": 1, "endLine": 3, "startColumn": 0, "endColumn": 0,
                }, {
                    "id": a, "kind": "variable", "name": "a", "qualifiedName": "var.a",
                    "filePath": "m/main.tf", "language": "terraform", "isExported": true,
                    "startLine": 1, "endLine": 1, "startColumn": 0, "endColumn": 15,
                    "signature": "variable \"a\"",
                }, {
                    "id": b, "kind": "constant", "name": "b", "qualifiedName": "local.b",
                    "filePath": "m/main.tf", "language": "terraform",
                    "startLine": 2, "endLine": 2, "startColumn": 18, "endColumn": 33,
                    "signature": "local.b",
                }],
                "edges": [
                    {"source": file, "target": a, "kind": "contains"},
                    {"source": file, "target": b, "kind": "contains"},
                ],
                "unresolvedReferences": [{
                    "fromNodeId": b, "referenceName": "var.a",
                    "referenceKind": "references", "line": 2, "column": 26,
                }],
                "errors": [], "durationMs": 0,
            })
        );
    }

    #[test]
    fn resource_references() {
        check(
            "a.tf",
            r#"resource "t" "n" {
  provider = aws.east
  a = var.x
  b = [local.y, t2.z[0].id, t3.w[*].id, data.d.e.f, f(module.m.o), plain, each.key, path.module]
  tags { c = module.r.outputs.v }
}"#,
            &["t.n"],
            &[
                "t.n provider.aws.east 2 2",
                "t.n var.x 3 6",
                "t.n local.y 4 7",
                "t.n t2.z 4 16",
                "t.n t3.w 4 28",
                "t.n data.d.e 4 40",
                "t.n module.m 4 54",
                "t.n module.m:output.o 4 54",
                "t.n module.r 5 13",
                "t.n module.r:output.outputs 5 13",
                "t.n module.r:remote-output.v 5 13",
            ],
        );
    }

    #[test]
    fn module_wiring_and_provider_maps() {
        check(
            "a.tf",
            r#"module "m" {
  source = "./x"
  version = "1"
  cidr = var.c
  providers = {
    aws = aws.east
    b = var.x.y
    aws.dns = google-beta
  }
  depends_on = [t.n]
}
module "r" {
 source = "reg/x"
 count = var.n
 in = 1
}"#,
            &["module.m", "module.r"],
            &[
                "module.m provider.aws.east 6 4",
                "module.m provider.google-beta 8 4",
                "module.m var.c 4 9",
                "module.m t.n 10 16",
                "module.m module.m:file 1 0",
                "module.m module.m:var.cidr 4 2",
                "module.r var.n 14 9",
                "module.r module.r:var.in 15 1",
            ],
        );
    }

    #[test]
    fn provider_aliases_and_selection() {
        let source = r#"provider "aws" { alias = "east" }
provider "aws" {
 region = var.r
}
provider "g" { alias = "" }
data "a" "b" { provider = c ? aws.x : aws.y }
data "a" "c" { provider = google-beta }
data "a" "d" { provider = "aws" }"#;
        check(
            "a.tf",
            source,
            &[
                "provider.aws.east",
                "provider.aws",
                "provider.g",
                "data.a.b",
                "data.a.c",
                "data.a.d",
            ],
            &[
                "provider.aws var.r 3 10",
                "data.a.c provider.google-beta 7 15",
            ],
        );
        let result = run("a.tf", source);
        let aliased = &result["nodes"][1];
        assert_eq!(aliased["kind"], "namespace");
        assert_eq!(aliased["name"], "aws.east");
        assert_eq!(aliased["signature"], "provider \"aws\" alias=\"east\"");
        assert_eq!(aliased["isExported"], false);
        assert_eq!(result["nodes"][4]["name"], "a.b");
    }

    #[test]
    fn blocks_without_symbols() {
        check(
            "a.tf",
            r#"moved {
 from = module.a.aws_x.b
 to = t.n
}
check "h" {
 data "a" "b" {}
 assert {
 condition = data.a.b.ok && module.m.o
 }
}
terraform {
 x = var.no
}
locals "l" { a = 1 }
resource "one" {}
resource "" "x" {}
variable v {}
output "o" { value = v.w }"#,
            &["data.a.b", "var.v", "output.o"],
            &[
                "file module.a 2 8",
                "file t.n 3 6",
                "file data.a.b 8 13",
                "file module.m 8 28",
                "output.o v.w 18 21",
            ],
        );
    }

    #[test]
    fn templates_loops_and_splats() {
        check(
            "x.tf",
            "locals {\n a = \"${var.b}-${local.c}\"\n h = <<EOT\n\
             hi \u{1F600} ${var.d} \u{E9} ${var.e}\nEOT\n \
             f = [for k, v in var.m : v.id if k != null]\n t = data.only\n \
             u = var.a.*.b\n w = module.m[\"k\"].out.deep\n}",
            &[
                "local.a", "local.h", "local.f", "local.t", "local.u", "local.w",
            ],
            &[
                "local.a var.b 2 8",
                "local.a local.c 2 17",
                "local.h var.d 4 8",
                "local.h var.e 4 19",
                "local.f v.id 6 26",
                "local.f var.m 6 18",
                "local.u var.a 8 5",
                "local.w module.m 9 5",
                "local.w module.m:output.out 9 5",
            ],
        );
    }

    #[test]
    fn tfvars_assignments_set_root_variables() {
        check(
            "p/x.tfvars",
            "region = \"r\"\nm = { a = var.q }\nfoo { inner = 1 }\nlocals { z = var.r }",
            &["local.z"],
            &[
                "file var.region 1 0",
                "file var.m 2 0",
                "local.z var.r 4 13",
            ],
        );
        // The extension is case-sensitive.
        check("x.TFVARS", "region = 1\n", &[], &[]);
        check("x.tf", "region = var.q\n", &[], &[]);
    }

    #[test]
    fn empty_files_keep_a_file_node_and_malformed_files_defer() {
        check("x.tf", "", &[], &[]);
        let error = crate::extract("x.tf", "terraform", "resource \"t\" \"n\" {\n a = \n");
        assert!(error.unwrap_err().starts_with("defer:"));
    }
}
