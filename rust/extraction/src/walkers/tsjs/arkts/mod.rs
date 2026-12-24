// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! ArkTS additions to the TS walker: mirrors src/extraction/languages/arkts.ts
//! and the `arkts` branch of `extractCall` / `extractStruct` in
//! src/extraction/tree-sitter.ts. Callers gate on `Variant::Arkts`.

use super::{Extra, Scope, Walker};
use crate::walkers::buffers::{edge_kind_index, StrRef};
use tree_sitter::Node;

/// `/^on[A-Z]/`
fn is_on_attribute(name: &str) -> bool {
    matches!(name.as_bytes(), [b'o', b'n', c, ..] if c.is_ascii_uppercase())
}

impl<'t> Walker<'t> {
    // --- extractStruct ----------------------------------------------------------

    pub(super) fn extract_arkts_struct(&mut self, node: Node<'t>) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let name = self.extract_name(node);
        let extra = Extra {
            docstring: crate::walkers::docstring::preceding_docstring(node, self.src),
            visibility: self.visibility_of(node),
            is_exported: Some(self.is_exported(node)),
            ..Extra::default()
        };
        let Some(row) = self.create_node("struct", &name, node, extra) else {
            return;
        };

        // No extractDecoratorsFor here: the TS side emits no `decorates` refs
        // for structs, only the node's decorator names.
        self.extract_inheritance(node, row);

        self.stack.push(Scope {
            row,
            kind: "struct",
            name,
        });
        for i in 0..body.named_child_count() {
            if let Some(child) = body.named_child(i) {
                self.visit_node(child);
            }
        }
        self.stack.pop();
    }

    // --- extractModifiers (decorator names) -------------------------------------

    /// The `decorators` column for a node being created (NONE_STR if none).
    pub(super) fn arkts_decorators(&mut self, node: Node<'t>) -> StrRef {
        if !matches!(
            node.kind(),
            "struct_declaration"
                | "public_field_definition"
                | "method_definition"
                | "function_declaration"
        ) {
            return self.arena.put_list(&[]);
        }

        let mut names: Vec<String> = Vec::new();
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i).filter(|c| c.kind() == "decorator") {
                names.extend(self.arkts_decorator_name(child));
            }
        }

        if let Some(parent) = node.parent() {
            let index = (0..parent.named_child_count()).find(|&i| {
                parent
                    .named_child(i)
                    .is_some_and(|sib| sib.start_byte() == node.start_byte())
            });
            let mut preceding: Vec<String> = Vec::new();
            for i in (0..index.unwrap_or(0)).rev() {
                let Some(sib) = parent.named_child(i).filter(|s| s.kind() == "decorator") else {
                    break;
                };
                preceding.extend(self.arkts_decorator_name(sib));
            }
            preceding.reverse();
            preceding.append(&mut names);
            names = preceding;
        }

        self.arena.put_list(&names)
    }

    fn arkts_decorator_name(&self, decorator: Node<'t>) -> Option<String> {
        for i in 0..decorator.named_child_count() {
            let Some(child) = decorator.named_child(i) else {
                continue;
            };
            if child.kind() == "identifier" {
                return Some(self.text(child).to_string());
            }
            if child.kind() == "call_expression" {
                if let Some(f) = child
                    .child_by_field_name("function")
                    .filter(|f| f.kind() == "identifier")
                {
                    return Some(self.text(f).to_string());
                }
            }
        }
        None
    }

    // --- extractCall (build() DSL) ----------------------------------------------

    /// The `arkts` branch of extractCall. Returns true when the node is fully
    /// handled; false means "fall through to the generic TS call path".
    pub(super) fn extract_arkts_call(&mut self, node: Node<'t>) -> bool {
        if self.stack.is_empty() {
            return true;
        }
        match node.kind() {
            // Shape 1: component with repeated property:/arguments: pairs.
            "arkui_component_expression" => {
                if let Some(component) = node
                    .child_by_field_name("function")
                    .filter(|f| f.kind() == "identifier")
                {
                    // Positioned at the expression, not the identifier.
                    self.push_call_ref(self.text(component), node);
                }
                for i in 0..node.child_count() {
                    let Some(child) = node.child(i).filter(|c| c.kind() == "property_identifier")
                    else {
                        continue;
                    };
                    self.emit_arkts_attr(child);
                    if is_on_attribute(self.text(child)) {
                        // First `arguments` before the next attribute name.
                        let args = (i + 1..node.child_count())
                            .filter_map(|k| node.child(k))
                            .take_while(|n| n.kind() != "property_identifier")
                            .find(|n| n.kind() == "arguments");
                        self.emit_arkts_this_handlers(args);
                    }
                }
                true
            }
            // Shape 2: fluent chain on a call result.
            "call_expression" => {
                let Some(func) = node.child_by_field_name("function") else {
                    return false;
                };
                let attr = match func.kind() {
                    "member_expression" | "arkui_dsl_decorator_member_expression" => {
                        let chained = func.kind() == "arkui_dsl_decorator_member_expression"
                            || func.child_by_field_name("object").is_some_and(|o| {
                                matches!(o.kind(), "call_expression" | "arkui_component_expression")
                            });
                        func.child_by_field_name("property").filter(|_| chained)
                    }
                    // Innermost call of a detached chain: the leading dot was
                    // consumed by the leading_dot_expression wrapper.
                    "identifier" => {
                        let mut parent = node.parent();
                        while let Some(p) = parent
                            .filter(|p| matches!(p.kind(), "member_expression" | "call_expression"))
                        {
                            parent = p.parent();
                        }
                        parent
                            .is_some_and(|p| p.kind() == "leading_dot_expression")
                            .then_some(func)
                    }
                    _ => None,
                };
                let Some(attr) = attr else { return false };
                self.emit_arkts_attr(attr);
                if is_on_attribute(self.text(attr)) {
                    self.emit_arkts_this_handlers(node.child_by_field_name("arguments"));
                }
                true
            }
            // Shape 3: detached segment; arguments sit in the next statement.
            "leading_dot_expression" => {
                let only = node
                    .named_child(0)
                    .filter(|c| node.named_child_count() == 1 && c.kind() == "identifier");
                if let Some(only) = only {
                    self.emit_arkts_attr(only);
                    if is_on_attribute(self.text(only)) {
                        let paren = node
                            .parent()
                            .and_then(|stmt| stmt.next_named_sibling())
                            .and_then(|next| next.named_child(0))
                            .filter(|p| p.kind() == "parenthesized_expression");
                        self.emit_arkts_this_handlers(paren);
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// Dot-prefixed so it can only resolve to an attribute helper.
    fn emit_arkts_attr(&mut self, name_node: Node<'t>) {
        let name = self.text(name_node);
        if !name.is_empty() {
            self.push_call_ref(&format!(".{name}"), name_node);
        }
    }

    /// A call ref for each bare `this.handler` among `args`.
    fn emit_arkts_this_handlers(&mut self, args: Option<Node<'t>>) {
        let Some(args) = args else { return };
        let kind = edge_kind_index("calls").unwrap();
        for i in 0..args.named_child_count() {
            let Some(arg) = args
                .named_child(i)
                .filter(|a| a.kind() == "member_expression")
            else {
                continue;
            };
            let is_this = arg
                .child_by_field_name("object")
                .is_some_and(|o| o.kind() == "this");
            if let Some(prop) = arg.child_by_field_name("property").filter(|_| is_this) {
                self.push_ref(self.top_row(), self.text(prop), kind, arg);
            }
        }
    }
}
