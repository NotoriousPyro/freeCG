// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The pinned TypeScript grammar treats the array suffix in `as import("m").T[]`
//! as element access with a missing identifier. Limit recovery to that
//! shape and require matching trees under both native and WASM encodings.
use tree_sitter::{Language, Node, Parser};

fn import_array(node: Node<'_>, source: &str) -> Option<()> {
    if !node.is_missing() || node.kind() != "identifier" {
        return None;
    }
    let index = node.parent()?;
    if index.kind() != "subscript_expression" || index.child_by_field_name("index")? != node {
        return None;
    }
    let cast = index.child_by_field_name("object")?;
    if cast.kind() != "as_expression" || source.get(cast.end_byte()..index.end_byte())? != "[]" {
        return None;
    }
    let member = cast.named_child(1)?;
    if member.kind() != "member_expression"
        || member.child_by_field_name("property")?.kind() != "property_identifier"
        || member.child_by_field_name("optional_chain").is_some()
    {
        return None;
    }
    let call = member.child_by_field_name("object")?;
    if call.kind() != "call_expression" || call.child_by_field_name("function")?.kind() != "import"
    {
        return None;
    }
    let args = call.child_by_field_name("arguments")?;
    if args.named_child_count() != 1 || args.named_child(0)?.kind() != "string" {
        return None;
    }
    Some(())
}

pub(super) fn equivalent(grammar: &Language, root: Node<'_>, source: &str) -> bool {
    if source.len() > 4 * 1024 * 1024 || !source.contains("import(") || !source.contains("[]") {
        return false;
    }
    let mut pending = vec![root];
    let mut found = false;
    while let Some(node) = pending.pop() {
        if node.is_error() {
            return false;
        }
        if node.is_missing() {
            if import_array(node, source).is_none() {
                return false;
            }
            found = true;
        } else {
            let mut cursor = node.walk();
            pending.extend(
                node.children(&mut cursor)
                    .filter(|n| n.has_error() || n.is_missing()),
            );
        }
    }
    if !found {
        return false;
    }
    let encoded: Vec<_> = source.encode_utf16().collect();
    let mut parser = Parser::new();
    if parser.set_language(grammar).is_err() {
        return false;
    }
    let Some(other) = parser.parse_utf16_le(&encoded, None) else {
        return false;
    };
    let (mut a, mut b) = (root.walk(), other.walk());
    // Tree cursors visit start and end offsets in ascending order. Convert
    // each source span once, including anonymous punctuation and trivia.
    let (mut byte, mut units) = (0, 0);
    let mut entering = true;
    loop {
        let (left, right) = (a.node(), b.node());
        if left.kind_id() != right.kind_id()
            || left.is_missing() != right.is_missing()
            || a.field_id() != b.field_id()
        {
            return false;
        }
        let (next, expected) = if entering {
            (left.start_byte(), right.start_byte())
        } else {
            (left.end_byte(), right.end_byte())
        };
        let Some(span) = source.get(byte..next) else {
            return false;
        };
        units += span.encode_utf16().count();
        if units * 2 != expected {
            return false;
        }
        byte = next;
        if entering {
            if a.goto_first_child() != b.goto_first_child() {
                return false;
            }
            entering = left.child_count() > 0;
        } else {
            entering = a.goto_next_sibling();
            if entering != b.goto_next_sibling() {
                return false;
            }
            if !entering {
                let parent = a.goto_parent();
                if parent != b.goto_parent() {
                    return false;
                }
                if !parent {
                    return true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_consistent_type_import_array_recovery() {
        let source =
            "const emoji = '\u{1f680}'; const x = read() as unknown as import('./types').Item[];";
        assert!(super::super::extract("a.ts", source, "typescript").is_ok());
        for malformed in [
            "const x=foo[];",
            "const x=import('./types').Item[];",
            "let a = ;",
        ] {
            assert!(
                super::super::extract("a.ts", &format!("{source}\n{malformed}"), "typescript")
                    .err()
                    .expect("malformed input must defer")
                    .starts_with("defer:")
            );
        }
    }
}
