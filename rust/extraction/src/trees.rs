// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The syntax tree of a file for all who read it. Its symbols, types and other facts
//! are found one after the other in one thread, which keeps the last tree for that.
use crate::files::FastMap;
use std::cell::RefCell;
use tree_sitter::{Language, Node, Parser, Tree};

struct Last {
    grammar: Language,
    source: String,
    tree: Tree,
}

thread_local! {
    static LAST: RefCell<Option<Last>> = const { RefCell::new(None) };
}

pub(crate) fn parse(grammar: &Language, source: &str) -> Option<Tree> {
    let known = LAST.with_borrow(|last| {
        let last = last.as_ref()?;
        (last.grammar == *grammar && last.source == source).then(|| last.tree.clone())
    });
    if known.is_some() {
        return known;
    }
    let mut parser = Parser::new();
    parser.set_language(grammar).ok()?;
    let tree = parser.parse(source, None)?;
    LAST.set(Some(Last {
        grammar: grammar.clone(),
        source: source.into(),
        tree: tree.clone(),
    }));
    Some(tree)
}

/// Numbers of the fields of the last grammar. A name is known by its place in the program.
#[derive(Default)]
struct Names {
    grammar: Option<Language>,
    ids: FastMap<(usize, usize), u16>,
}

thread_local! {
    static NAMES: RefCell<Names> = RefCell::default();
}

/// `child_by_field_name` of the library compares the name with those of all fields, each
/// time. That took most of the time of some readers.
pub(crate) trait Fields<'t> {
    fn field(&self, name: &'static str) -> Option<Node<'t>>;
}

impl<'t> Fields<'t> for Node<'t> {
    fn field(&self, name: &'static str) -> Option<Node<'t>> {
        let id = NAMES.with_borrow_mut(|names| {
            let grammar = self.language();
            if names.grammar.as_ref() != Some(&*grammar) {
                names.grammar = Some(Language::clone(&grammar));
                names.ids.clear();
            }
            let key = (name.as_ptr().addr(), name.len());
            *(names.ids.entry(key))
                .or_insert_with(|| grammar.field_id_for_name(name).map_or(0, u16::from))
        });
        // No field has the number 0.
        (id != 0).then(|| self.child_by_field_id(id)).flatten()
    }
}

/// Calls `read` with each named child. The library finds a child by its number from the
/// first one, which takes too long in a wide node.
pub(crate) fn each_named<'t>(node: Node<'t>, mut read: impl FnMut(Node<'t>)) {
    let count = node.named_child_count();
    if count <= 3 {
        (0..count)
            .filter_map(|i| node.named_child(i))
            .for_each(read);
        return;
    }
    let mut cursor = node.walk();
    let mut more = cursor.goto_first_child();
    while more {
        let child = cursor.node();
        if child.is_named() {
            read(child);
        }
        more = cursor.goto_next_sibling();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_those_of_the_library() {
        for (name, source) in [
            (
                "typescript",
                "class A extends B { f(a = 1) { return this.g(a) } }",
            ),
            (
                "python",
                "class A(B):\n  def f(self, a=1): return self.g(a)\n",
            ),
            ("typescript", "for (const x of y) { if (x) z() }"),
        ] {
            let tree = parse(&crate::walkers::grammar_for(name).unwrap(), source).unwrap();
            let mut pending = vec![tree.root_node()];
            while let Some(node) = pending.pop() {
                for field in [
                    "name",
                    "body",
                    "left",
                    "function",
                    "object",
                    "no such field",
                ] {
                    assert_eq!(node.field(field), node.child_by_field_name(field));
                }
                let mut each = Vec::new();
                each_named(node, |child| each.push(child));
                let all = 0..node.named_child_count();
                assert!(all.filter_map(|i| node.named_child(i)).eq(each));
                pending.extend(node.children(&mut node.walk()));
            }
        }
    }

    #[test]
    fn a_tree_serves_only_its_own_text_and_grammar() {
        let grammar = |name| crate::walkers::grammar_for(name).unwrap();
        let (script, python) = (grammar("typescript"), grammar("python"));
        let kind = |grammar, source: &str| {
            let tree = parse(grammar, source).unwrap();
            tree.root_node().child(0).unwrap().kind().to_owned()
        };
        assert_eq!(kind(&script, "f(1)"), "expression_statement");
        assert_eq!(kind(&script, "f(1)"), "expression_statement");
        assert_eq!(kind(&script, "class A {}"), "class_declaration");
        assert_eq!(kind(&python, "class A: 1"), "class_definition");
        assert_eq!(parse(&python, "f(1)").unwrap().root_node().kind(), "module");
        assert_eq!(
            parse(&script, "f(1)").unwrap().root_node().kind(),
            "program"
        );
    }
}
