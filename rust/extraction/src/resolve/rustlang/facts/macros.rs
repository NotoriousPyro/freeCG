// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Expressions in macro arguments.
//!
//! The syntax tree has only tokens there. Most macros take ordinary expressions, so the
//! argument list is parsed again as a tuple, an array or a block. If that fails, each part
//! between separators is tried on its own. The parser sees only that range of the file, so
//! all places stay as they are.

use super::{child, children, Facts};
use crate::value::json;
use tree_sitter::{Node, Point, Range, Tree};

/// Macros whose tokens are not code of this place.
const QUOTES: &[&str] = &[
    "quote",
    "quote_spanned",
    "parse_quote",
    "parse_quote_spanned",
    "stringify",
    "macro_rules",
    "concat",
    "include",
    "include_str",
    "include_bytes",
    "env",
    "option_env",
    "cfg",
];

/// Macros that evaluate their arguments as they are written.
#[rustfmt::skip]
const PLAIN: &[&str] = &[
    "format", "format_args", "print", "println", "eprint", "eprintln", "write", "writeln",
    "assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne",
    "panic", "todo", "unimplemented", "unreachable", "vec", "dbg", "matches",
    "log", "trace", "debug", "info", "warn", "error", "bail", "ensure", "anyhow",
];

fn parse(patched: &[u8], from: usize, at: Point) -> Option<Tree> {
    let mut parser = tree_sitter::Parser::new();
    let grammar = codegraph_kernel::grammar_for("rust")?;
    parser.set_language(&grammar).ok()?;
    let range = Range {
        start_byte: from,
        end_byte: from + patched.len(),
        start_point: at,
        end_point: Point::new(usize::MAX, usize::MAX),
    };
    parser.set_included_ranges(&[range]).ok()?;
    let mut read = |byte: usize, _: Point| {
        byte.checked_sub(from)
            .and_then(|at| patched.get(at..))
            .unwrap_or_default()
    };
    let tree = parser.parse_with_options(&mut read, None, None)?;
    (!tree.root_node().has_error()).then_some(tree)
}

/// Replace a part by spaces and keep its lines.
fn blank(text: &mut [u8]) {
    for byte in text.iter_mut().filter(|b| !matches!(b, b'\n' | b'\r')) {
        *byte = b' ';
    }
}

/// The only expression of a parsed fragment.
fn only(tree: &Tree) -> Option<Node<'_>> {
    let parts = children(tree.root_node());
    let [part] = parts[..] else { return None };
    match part.kind() {
        "expression_statement" => part.named_child(0),
        _ => Some(part),
    }
}

impl Facts<'_> {
    /// Row of what a macro makes.
    pub(super) fn macro_call(&mut self, node: Node<'_>) -> usize {
        let name = node
            .child_by_field_name("macro")
            .map(|n| n.child_by_field_name("name").unwrap_or(n));
        let name = name.map_or("", |n| self.text(n));
        let Some(list) = child(node, "token_tree").filter(|_| !QUOTES.contains(&name)) else {
            return 0;
        };
        let depth = self.env.len();
        let outer = self.loose;
        self.loose |= !PLAIN.contains(&name);
        let rows = match name {
            "matches" => self.matched(node, list),
            _ => self.fragment(list),
        };
        self.loose = outer;
        self.env.truncate(depth);
        match name {
            "vec" => {
                let element = self.add(json!(["|", rows]));
                self.add(json!(["X", "Vec", [element]]))
            }
            "format" => self.add(json!(["X", "String", []])),
            "dbg" if rows.len() == 1 => rows[0],
            _ => 0,
        }
    }

    /// Visit an argument list, a block or an array. Returns the rows of its parts.
    fn fragment(&mut self, list: Node<'_>) -> Vec<usize> {
        let mut patched = self.text(list).as_bytes().to_vec();
        patched.push(b';');
        if let Some(rows) = self.reread(&patched, list.start_byte(), list.start_position()) {
            return rows;
        }
        self.parts(list);
        vec![]
    }

    fn reread(&mut self, patched: &[u8], from: usize, at: Point) -> Option<Vec<usize>> {
        let tree = parse(patched, from, at)?;
        let mut rows = Vec::new();
        for part in children(tree.root_node()) {
            let inner = match part.kind() {
                "expression_statement" => part.named_child(0).unwrap_or(part),
                _ => part,
            };
            match inner.kind() {
                "tuple_expression" | "array_expression" | "parenthesized_expression" => {
                    rows.extend(children(inner).into_iter().map(|n| self.expr(n)));
                }
                _ => {
                    self.expr(inner);
                }
            }
        }
        self.trees.push(tree);
        Some(rows)
    }

    /// Visit what stands between separators, and lists inside of what is no expression.
    fn parts(&mut self, list: Node<'_>) {
        let mut cursor = list.walk();
        let tokens: Vec<_> = list.children(&mut cursor).collect();
        let Some((_, tokens)) = tokens.split_first() else {
            return;
        };
        let mut first = 0;
        for (at, token) in tokens.iter().enumerate() {
            let ends =
                matches!(self.text(*token), "," | ";" | "=>" | ":") || at + 1 == tokens.len();
            if !ends {
                continue;
            }
            let part = &tokens[std::mem::replace(&mut first, at + 1)..at];
            let (Some(start), Some(end)) = (part.first(), part.last()) else {
                continue;
            };
            // Between parentheses, a block is an expression too.
            let from = start.start_byte();
            let text = self.src.get(from..end.end_byte()).unwrap_or_default();
            // A name alone says little, and `a -> b` or `$a` fail to parse.
            if part.len() > 1 || start.kind() == "token_tree" {
                let mut patched = text.as_bytes().to_vec();
                patched.push(b';');
                if self
                    .reread(&patched, from, start.start_position())
                    .is_some()
                {
                    continue;
                }
            }
            for inner in part.iter().filter(|n| n.kind() == "token_tree") {
                self.fragment(*inner);
            }
        }
    }

    /// `matches!(value, pattern if condition)`
    fn matched(&mut self, node: Node<'_>, list: Node<'_>) -> Vec<usize> {
        let mut cursor = list.walk();
        let comma = list
            .children(&mut cursor)
            .find(|n| self.text(*n) == ",")
            .map(|n| n.start_byte());
        let (from, Some(comma)) = (node.start_byte(), comma) else {
            return vec![];
        };
        let open = list.start_byte();
        let mut value = self.src.as_bytes()[open..comma].to_vec();
        value.extend(b");");
        let rows = self.reread(&value, open, list.start_position());
        let row = rows.and_then(|r| r.first().copied()).unwrap_or(0);
        let mut arm = self.src.as_bytes()[from..list.end_byte() - 1].to_vec();
        blank(&mut arm[..comma + 1 - from]);
        // As long as `matches!`, on the same line.
        arm[..8].copy_from_slice(b"match 0{");
        arm.extend(b"=>0}");
        if let Some(tree) = parse(&arm, from, node.start_position()) {
            let arm = only(&tree)
                .and_then(|n| n.child_by_field_name("body"))
                .and_then(|n| n.named_child(0))
                .and_then(|n| n.child_by_field_name("pattern"));
            if let Some(pattern) = arm {
                self.guarded(pattern, row);
            }
            self.trees.push(tree);
        }
        vec![]
    }
}
