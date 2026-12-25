// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The syntax tree of a file for all who read it. Its symbols, types and other facts
//! are found one after the other in one thread, which keeps the last tree for that.
use std::cell::RefCell;
use tree_sitter::{Language, Parser, Tree};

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

#[cfg(test)]
mod tests {
    use super::*;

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
