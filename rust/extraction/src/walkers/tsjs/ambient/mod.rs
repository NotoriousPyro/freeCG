// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Syntax evidence only. The caller restricts this to `.d.ts` files and binds imports.
use tree_sitter::Node;

/// Top-level `declare module 'name' { ... }` declarations with a bare specifier,
/// as `(name, first_line, last_line)` of the braced body, 1 based and inclusive.
///
/// In a file that is itself an external module such declarations augment
/// another module, so nothing is returned. A tree with syntax errors is also
/// rejected: recovery can lift nested code or hide a top-level import.
pub(super) fn modules(root: Node<'_>, source: &str) -> Vec<(String, u32, u32)> {
    if root.has_error() {
        return Vec::new();
    }
    let mut cursor = root.walk();
    let mut found = Vec::new();
    for statement in root.named_children(&mut cursor) {
        match statement.kind() {
            // `import A = N.B` is an `import_alias` and does not make a module.
            "import_statement" | "export_statement" => return Vec::new(),
            "ambient_declaration" => found.extend(declared(statement, source)),
            _ => {}
        }
    }
    found
}

fn declared(statement: Node<'_>, source: &str) -> Option<(String, u32, u32)> {
    let mut cursor = statement.walk();
    let module = statement
        .named_children(&mut cursor)
        .find(|n| n.kind() == "module")?;
    let name = module.child_by_field_name("name")?;
    // Shorthand `declare module 'x';` has no body.
    let body = module.child_by_field_name("body")?;
    if name.kind() != "string" {
        return None;
    }
    // Escapes add siblings to the fragment, and an empty string has no child.
    let mut cursor = name.walk();
    let mut parts = name.named_children(&mut cursor);
    let fragment = parts.next()?;
    if fragment.kind() != "string_fragment" || parts.next().is_some() {
        return None;
    }
    let spec = source.get(fragment.byte_range())?;
    if !bare(spec) {
        return None;
    }
    Some((
        spec.to_owned(),
        body.start_position().row as u32 + 1,
        body.end_position().row as u32 + 1,
    ))
}

// Rejects relative and rooted paths, wildcard patterns and backslashes.
// URI-like names such as `node:fs` remain bare.
fn bare(spec: &str) -> bool {
    let bytes = spec.as_bytes();
    let drive = bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    !(spec == "."
        || spec == ".."
        || spec.starts_with("./")
        || spec.starts_with("../")
        || spec.starts_with('/')
        || drive
        || spec.contains(['*', '\\']))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> tree_sitter::Tree {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&crate::walkers::langs::grammar_for("typescript").unwrap())
            .unwrap();
        parser.parse(source, None).unwrap()
    }

    fn collect(source: &str) -> Vec<(String, u32, u32)> {
        let tree = parse(source);
        assert!(
            !tree.root_node().has_error(),
            "{}",
            tree.root_node().to_sexp()
        );
        modules(tree.root_node(), source)
    }

    #[test]
    fn body_lines_of_bare_modules() {
        let source = r#"/** override */
declare module 'web-tree-sitter' {
  export interface Point { row: number; }
  export class Parser {}
}
declare /* c */ module "@scope/pkg/sub"
{
}
declare module 'node:fs' {}"#;
        assert_eq!(
            collect(source),
            vec![
                ("web-tree-sitter".into(), 2, 5),
                ("@scope/pkg/sub".into(), 7, 8),
                ("node:fs".into(), 9, 9),
            ]
        );
    }

    #[test]
    fn excludes_other_names_and_shapes() {
        let source = r#"
declare module './local' {}
declare module '../up' {}
declare module '.' {}
declare module '..' {}
declare module '/root' {}
declare module 'C:/root' {}
declare module '*.css' {}
declare module 'a\u0062' {}
declare module '' {}
declare module 'shorthand';
declare module Legacy {}
declare namespace N { const x: number; }
declare global { interface Window {} }
"#;
        assert!(collect(source).is_empty());
    }

    #[test]
    fn excludes_nested_modules() {
        let source = "declare namespace N {\n  module 'nested' {}\n}\ndeclare module 'outer' {\n  module 'inner' {}\n}";
        assert_eq!(collect(source), vec![("outer".into(), 4, 6)]);
    }

    #[test]
    fn excludes_augmentations_in_external_modules() {
        for marker in [
            "import 'x';",
            "import type { A } from 'a';",
            "import fs = require('fs');",
            "export {};",
            "export interface A {}",
            "export = value;",
        ] {
            let source = format!("declare module 'pkg' {{}}\n{marker}");
            assert!(collect(&source).is_empty(), "{marker}");
        }
        assert_eq!(
            collect("import A = N.B;\ndeclare module 'pkg' {}"),
            vec![("pkg".into(), 2, 2)]
        );
    }

    #[test]
    fn rejects_trees_with_errors() {
        let source = "declare module 'pkg' {}\ndeclare module 'broken' {";
        let tree = parse(source);
        assert!(tree.root_node().has_error());
        assert!(modules(tree.root_node(), source).is_empty());
    }
}
