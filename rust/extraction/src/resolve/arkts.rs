// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! ArkUI state changes and component calls.
use super::{nodes, unique, Hit, Names};
use crate::value::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use tree_sitter::Node;

fn decorated(node: &Value, names: &[&str]) -> bool {
    node["decorators"].as_array().is_some_and(|items| {
        items
            .iter()
            .any(|n| n.as_str().is_some_and(|s| names.contains(&s)))
    })
}

pub(super) fn resolve<'a>(
    names: &Names<'a>,
    path: &str,
    file: &Value,
    site: &Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] != "calls" {
        return None;
    }
    let name = site["referenceName"].as_str()?;
    let node = if let Some(attr) = name.strip_prefix('.') {
        unique(
            names
                .get(attr)?
                .iter()
                .copied()
                .filter(|n| decorated(n, &["Extend", "Styles", "Builder"])),
        )?
    } else {
        let caller = nodes(file).find(|n| n["id"] == site["fromNodeId"])?;
        let owner = caller["qualifiedName"]
            .as_str()?
            .rsplit_once("::")
            .map(|v| v.0);
        let pool = names.get(name.strip_prefix("this.").unwrap_or(name))?;
        unique(pool.iter().copied().filter(|n| {
            match n["kind"].as_str() {
                Some("struct" | "function") => !name.starts_with("this."),
                Some("method") => {
                    n["filePath"] == path
                        && n["qualifiedName"]
                            .as_str()
                            .and_then(|q| q.rsplit_once("::"))
                            .map(|v| v.0)
                            == owner
                }
                _ => false,
            }
        }))?
    };
    Some(Hit {
        node,
        confidence: 0.9,
        strategy: "exact-match",
    })
}

fn mutation<'a>(n: Node<'_>, src: &'a str) -> Option<&'a str> {
    let field = |n: Node<'_>| {
        n.child_by_field_name("property")
            .map(|p| &src[p.byte_range()])
    };
    let target = match n.kind() {
        "update_expression" => n.child_by_field_name("argument")?,
        "assignment_expression" | "augmented_assignment_expression" => {
            n.child_by_field_name("left")?
        }
        "call_expression" => {
            let callee = n.child_by_field_name("function")?;
            if !matches!(
                field(callee)?,
                "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "fill"
            ) {
                return None;
            }
            callee.child_by_field_name("object")?
        }
        _ => return None,
    };
    if target.child_by_field_name("object")?.kind() != "this" {
        return None;
    }
    field(target)
}

/// Read the same syntax tree used for extraction, excluding comments and strings.
pub(crate) fn annotate(file: &mut Value, src: &str, root: Node<'_>) {
    let mut methods = BTreeMap::new();
    let mut fields: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for n in nodes(file) {
        let Some((owner, name)) = n["qualifiedName"]
            .as_str()
            .and_then(|q| q.rsplit_once("::"))
        else {
            continue;
        };
        if n["kind"] == "method" {
            methods.insert((owner, name), n);
        }
        if n["kind"] == "property"
            && decorated(
                n,
                &[
                    "State",
                    "Prop",
                    "Link",
                    "Provide",
                    "Consume",
                    "StorageLink",
                    "StorageProp",
                    "LocalStorageLink",
                    "LocalStorageProp",
                    "ObjectLink",
                    "Local",
                    "Provider",
                    "Consumer",
                ],
            )
        {
            fields.entry(owner).or_default().insert(name);
        }
    }
    if fields.is_empty() {
        return;
    }
    let mut edges = Vec::new();
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if node.kind() != "struct_declaration" {
            pending.extend(node.named_children(&mut node.walk()));
            continue;
        }
        let (Some(id), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            continue;
        };
        let owner = &src[id.byte_range()];
        let (Some(props), Some(build)) = (fields.get(owner), methods.get(&(owner, "build"))) else {
            continue;
        };
        let mut added = 0;
        for method in body
            .named_children(&mut body.walk())
            .filter(|m| m.kind() == "method_definition")
        {
            let Some(name) = method.child_by_field_name("name") else {
                continue;
            };
            let Some(m) = methods.get(&(owner, &src[name.byte_range()])) else {
                continue;
            };
            if m["id"] == build["id"] {
                continue;
            }
            let mut work = vec![method];
            while let Some(n) = work.pop() {
                if mutation(n, src).is_some_and(|prop| props.contains(prop)) {
                    edges.push(json!({"source":m["id"],"target":build["id"],"kind":"calls","line":m["startLine"],"provenance":"heuristic",
                        "metadata":{"synthesizedBy":"arkui-state","via":"state assignment","registeredAt":format!("{}:{}",build["filePath"].as_str().unwrap_or_default(),build["startLine"])}}));
                    added += 1;
                    break;
                }
                work.extend(n.named_children(&mut n.walk()));
            }
            if added == 40 {
                break;
            }
        }
    }
    file["arkStateEdges"] = edges.into();
}

#[cfg(test)]
mod tests {
    #[test]
    fn state_changes_are_not_inferred_from_comments_or_string_literals() {
        let source = r#"@Component
struct Model {
  @State count: number = 0
  @State items: number[] = []
  show() { return "this.count++" }
  check() { return this.count == 2 }
  idle() { /* this.items.push(42) */ }
  add() { this.items.push(42); this.count++ }
  build() { Text('demo') }
}
"#;
        let data = crate::extract_native("Model.ets", "arkts", source, true).unwrap();
        let edges = data["arkStateEdges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        let method =
            |name: &str| super::nodes(&data).find(|n| n["name"] == name).unwrap()["id"].clone();
        assert_eq!(edges[0]["source"], method("add"));
        assert_eq!(edges[0]["target"], method("build"));
    }
}
