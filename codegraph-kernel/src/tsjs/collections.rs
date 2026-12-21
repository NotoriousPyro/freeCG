//! Preserve the original extraction output but prevent a bare method name
//! from resolving to a project symbol when the receiver is a collection.
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

const TYPES: [&str; 4] = ["Map", "Set", "WeakMap", "WeakSet"];

fn instance(node: Node<'_>) -> bool {
    !node
        .children(&mut node.walk())
        .any(|c| c.kind() == "static")
}

fn field<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    if node.kind() != "member_expression" || node.child_by_field_name("object")?.kind() != "this" {
        return None;
    }
    source.get(node.child_by_field_name("property")?.byte_range())
}

fn candidate<'a>(node: Node<'_>, source: &'a str) -> Option<(usize, &'a str, &'a str)> {
    let func = node.child_by_field_name("function")?;
    if func.kind() != "member_expression" {
        return None;
    }
    let name = field(func.child_by_field_name("object")?, source)?;
    let method = source.get(func.child_by_field_name("property")?.byte_range())?;
    let mut parent = node.parent()?;
    // Nested calls can share a start position and method spelling. The
    // reference key cannot distinguish the two calls in m.get(k)?.get(v).
    while parent.start_byte() == node.start_byte() {
        if parent.kind() == "call_expression"
            && parent
                .child_by_field_name("function")
                .and_then(|f| f.child_by_field_name("property"))
                .is_some_and(|p| &source[p.byte_range()] == method)
        {
            return None;
        }
        parent = parent.parent()?;
    }
    loop {
        match parent.kind() {
            "method_definition" if instance(parent) && parent.parent()?.kind() == "class_body" => {
                return Some((parent.parent()?.start_byte(), name, method))
            }
            "method_definition"
            | "function_expression"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "class_body" => return None,
            _ => parent = parent.parent()?,
        }
    }
}

fn builtin_method(ty: &str, method: &str) -> bool {
    match method {
        "has" | "delete" => true,
        "get" | "set" => matches!(ty, "Map" | "WeakMap"),
        "add" => matches!(ty, "Set" | "WeakSet"),
        "clear" | "entries" | "keys" | "values" | "forEach" => matches!(ty, "Set" | "Map"),
        _ => false,
    }
}

pub(super) fn calls(root: Node<'_>, source: &str) -> Vec<(u32, u32, String)> {
    if root.descendant_count() > 250_000
        || !source.contains("class")
        || !source.contains("this.")
        || !(source.contains("new Map")
            || source.contains("new Set")
            || source.contains("new Weak"))
    {
        return Vec::new();
    }
    let mut fields = HashMap::new();
    let mut shadow = HashSet::new();
    let mut writes = HashSet::new();
    let mut sites = Vec::new();
    let mut cursor = root.walk();
    let mut depth = 0usize;
    loop {
        let node = cursor.node();
        match node.kind() {
            // Any competing use of a constructor name as a binding in
            // this file disables its hints, even in a disjoint scope.
            "identifier" | "shorthand_property_identifier_pattern" | "type_identifier" => {
                let text = &source[node.byte_range()];
                if TYPES.contains(&text) {
                    if let Some(p) = node.parent() {
                        let type_use = node.kind() == "type_identifier"
                            && (p.kind() == "generic_type"
                                || p.child_by_field_name("name") != Some(node));
                        if !type_use
                            && !(p.kind() == "new_expression"
                                && p.child_by_field_name("constructor") == Some(node))
                        {
                            shadow.insert(text);
                        }
                    }
                }
            }
            "public_field_definition" | "field_definition" if instance(node) => {
                if let (Some(body), Some(key)) = (
                    node.parent(),
                    node.child_by_field_name("name")
                        .or_else(|| node.child_by_field_name("property")),
                ) {
                    let ty = node
                        .child_by_field_name("value")
                        .filter(|v| v.kind() == "new_expression")
                        .and_then(|v| v.child_by_field_name("constructor"))
                        .map(|n| &source[n.byte_range()])
                        .filter(|t| TYPES.contains(t))
                        .filter(|ty| {
                            node.child_by_field_name("type").is_none_or(|annotation| {
                                annotation.named_child_count() == 1
                                    && annotation
                                        .named_child(0)
                                        .filter(|n| n.kind() == "generic_type")
                                        .and_then(|n| n.child_by_field_name("name"))
                                        .is_some_and(|n| &source[n.byte_range()] == *ty)
                            })
                        });
                    fields
                        .entry((body.start_byte(), &source[key.byte_range()]))
                        .and_modify(|t| *t = None)
                        .or_insert(ty);
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                if let Some(name) = node
                    .child_by_field_name("left")
                    .and_then(|n| field(n, source))
                {
                    writes.insert(name);
                }
            }
            "call_expression" => {
                if let Some((body, name, method)) = candidate(node, source) {
                    sites.push((node, body, name, method));
                }
            }
            _ => (),
        }
        if cursor.goto_first_child() {
            depth += 1;
            if depth > 256 {
                return Vec::new();
            }
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break;
            }
            depth -= 1;
        }
        if depth == 0 {
            break;
        }
    }
    let mut previous = (usize::MAX, 0, 0u32);
    sites
        .into_iter()
        .filter_map(|(node, body, name, method)| {
            let ty = fields.get(&(body, name)).copied().flatten()?;
            if shadow.contains(ty) || writes.contains(name) || !builtin_method(ty, method) {
                return None;
            }
            let pos = node.start_position();
            let byte = node.start_byte();
            if previous.0 != pos.row {
                previous = (pos.row, byte - pos.column, 0);
            }
            let col = previous.2 + crate::textutil::utf16_len(&source[previous.1..byte]) as u32;
            previous = (pos.row, byte, col);
            Some((pos.row as u32 + 1, col, method.to_owned()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn collect(source: &str) -> Vec<(u32, u32, String)> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::langs::grammar_for("typescript").unwrap())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        assert!(!tree.root_node().has_error());
        calls(tree.root_node(), source)
    }
    #[test]
    fn collection_calls_require_an_unshadowed_constructor_and_instance() {
        let src="class C { f(){ this.m.get(1); (()=>this.m.has(1))(); function g(){this.m.get(1)} } m=new Map(); static h(){this.m.get(1)} }";
        assert_eq!(
            collect(src)
                .iter()
                .map(|r| r.2.as_str())
                .collect::<Vec<_>>(),
            ["get", "has"]
        );
        assert_eq!(
            collect(&src.replace("m=new Map()", "m: Map<string, number> = new Map()")).len(),
            2
        );
        assert!(collect(&src.replace("m=new Map()", "m: Custom<string> = new Map()")).is_empty());
        assert!(collect("class C { m=new Map(); f(){ this.m.get(1)?.get(2); } }").is_empty());
        for prefix in [
            "class Map {}",
            "import { Map } from './mine';",
            "const Map = MyMap;",
        ] {
            assert!(collect(&format!("{prefix} {src}")).is_empty());
        }
        assert!(
            collect(&src.replace("m=new Map();", "m=new Map(); reset(){this.m=new Other();}"))
                .is_empty()
        );
        assert!(collect(&src.replace("new Map", "new Set"))
            .iter()
            .all(|r| r.2 == "has"));
        assert!(collect(&src.replace("new Map", "new Store")).is_empty());
    }
}
