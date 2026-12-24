// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Erlang behaviour-callback dispatch, a port of `erlangBehaviourDispatchEdges`
//! in SpannerCG's `src/resolution/callback-synthesizer.ts`. A call `Var:fn(..)` links to the
//! exported `fn` of every implementer of the one behaviour that declares
//! `-callback fn` with the call's arity.
//!
//! `annotate_erlang` reads the syntax tree where the reference scans stripped
//! text, so strings are ignored and `<<A, B>>` is one argument.

use super::{Files, Link};
use crate::value::{json, Value};
use std::collections::{BTreeMap, HashSet};
use tree_sitter::Node;

const KEY: &str = "erlangBehaviour";
const FANOUT_CAP: usize = 24;

fn text<'s>(node: Node, source: &'s str) -> &'s str {
    &source[node.byte_range()]
}

fn arity(arguments: Node) -> usize {
    let mut cursor = arguments.walk();
    let count = arguments
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
        .count();
    count
}

/// `-callback name(..)`, taking the arity of the first signature.
fn callback(node: Node, source: &str) -> Option<Value> {
    if node.child_by_field_name("module").is_some() {
        return None;
    }
    let name = text(node.child_by_field_name("fun")?, source).trim_matches('\'');
    let signature = node.child_by_field_name("sigs")?;
    let arguments = signature.child_by_field_name("args")?;
    Some(json!([name, arity(arguments)]))
}

/// `Var:fn(..)` with a variable module and a literal, unquoted function name.
fn dispatch(node: Node, source: &str) -> Option<Value> {
    let qualifier = node.child_by_field_name("module")?;
    let module = qualifier.child_by_field_name("module")?;
    let call = node.child_by_field_name("fun")?;
    if module.kind() != "var" || call.kind() != "call" {
        return None;
    }
    let function = call.child_by_field_name("expr")?;
    let arguments = call.child_by_field_name("args")?;
    let name = text(function, source);
    // The reference pattern allows no space around `:` or before `(`.
    let adjacent = module.end_byte() + 1 == function.start_byte()
        && function.end_byte() == arguments.start_byte();
    if !adjacent
        || function.kind() != "atom"
        || name.starts_with('\'')
        || !text(module, source).starts_with(|c: char| c.is_ascii_uppercase())
    {
        return None;
    }
    // Use the token position even at column zero. The reference regex
    // can consume the preceding newline and report the previous line.
    let line = module.start_position().row + 1;
    Some(json!([name, arity(arguments), line]))
}

/// Record callback names and arities and dispatch sites. No source is kept.
pub(crate) fn annotate_erlang(file: &mut Value, source: &str, root: Node<'_>) {
    if !source.contains(':') && !source.contains("-callback") {
        return;
    }
    let mut callbacks = Vec::new();
    let mut dispatches = Vec::new();
    // Iterative preorder, so deeply nested terms cannot overflow the stack.
    let mut cursor = root.walk();
    'walk: loop {
        let node = cursor.node();
        match node.kind() {
            "callback" => callbacks.extend(callback(node, source)),
            "remote" => dispatches.extend(dispatch(node, source)),
            _ => {}
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    if !callbacks.is_empty() || !dispatches.is_empty() {
        file[KEY] = json!({"callbacks": callbacks, "dispatches": dispatches});
    }
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn erlang_source(path: &str) -> bool {
    path.ends_with(".erl") || path.ends_with(".hrl")
}

/// The tightest function around `line`; the later of equal starts wins.
fn enclosing(file: &Value, line: u64) -> Option<&str> {
    list(&file["nodes"])
        .filter(|n| {
            matches!(
                n["kind"].as_str(),
                Some("method" | "function" | "component")
            )
        })
        .filter(|n| {
            let start = n["startLine"].as_u64();
            let end = n["endLine"].as_u64().or(start);
            start.is_some_and(|s| s <= line) && end.is_some_and(|e| e >= line)
        })
        .max_by_key(|n| n["startLine"].as_u64())?["id"]
        .as_str()
}

/// Heuristic `calls` edges. `resolved` supplies the `implements` edges.
pub(super) fn edges(files: &Files, resolved: &[Vec<Link>]) -> Vec<Value> {
    // Module node id and name for each file, and the file of each module.
    let mut modules = BTreeMap::new();
    let mut module_paths = BTreeMap::new();
    for (path, file) in files.iter().filter(|(p, _)| erlang_source(p)) {
        for node in list(&file["nodes"]) {
            if node["kind"] == "namespace" && node["language"] == "erlang" {
                if let (Some(id), Some(name)) = (node["id"].as_str(), node["name"].as_str()) {
                    modules.entry(path).or_insert((id, name));
                    module_paths.insert(id, path);
                }
            }
        }
    }

    // `(fn, arity)` to the behaviours declaring it, by module id.
    let mut declaring: BTreeMap<(&str, u64), BTreeMap<&str, &str>> = BTreeMap::new();
    for (path, file) in files.iter().filter(|(p, _)| erlang_source(p)) {
        let Some(&(id, module)) = modules.get(path) else {
            continue;
        };
        for callback in list(&file[KEY]["callbacks"]) {
            if let (Some(name), Some(arity)) = (callback[0].as_str(), callback[1].as_u64()) {
                declaring
                    .entry((name, arity))
                    .or_default()
                    .insert(id, module);
            }
        }
    }
    if declaring.is_empty() {
        return Vec::new();
    }

    let mut implementers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for edge in resolved
        .iter()
        .flatten()
        .filter(|e| e["kind"] == "implements")
    {
        let source = edge["source"].as_str();
        if let (Some(path), Some(behaviour)) = (
            source.and_then(|id| module_paths.get(id)),
            edge["target"].as_str(),
        ) {
            implementers.entry(behaviour).or_default().push(path);
        }
    }

    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    let mut cache = BTreeMap::new();
    for (path, file) in files.iter().filter(|(p, _)| erlang_source(p)) {
        for site in list(&file[KEY]["dispatches"]) {
            let (Some(name), Some(arity), Some(line)) =
                (site[0].as_str(), site[1].as_u64(), site[2].as_u64())
            else {
                continue;
            };
            let Some(behaviours) = declaring.get(&(name, arity)) else {
                continue;
            };
            if behaviours.len() != 1 {
                continue;
            }
            let Some((&behaviour, &module)) = behaviours.first_key_value() else {
                continue;
            };
            let targets = cache.entry((behaviour, name)).or_insert_with(|| {
                implementers
                    .get(behaviour)
                    .into_iter()
                    .flatten()
                    .filter_map(|implementer| {
                        list(&files[*implementer]["nodes"]).find(|n| {
                            n["kind"] == "function" && n["name"] == name && n["isExported"] != false
                        })?["id"]
                            .as_str()
                    })
                    .take(FANOUT_CAP + 1)
                    .collect::<Vec<&str>>()
            });
            if targets.is_empty() || targets.len() > FANOUT_CAP {
                continue;
            }
            let Some(source) = enclosing(file, line) else {
                continue;
            };
            for &target in targets.iter() {
                if target != source && seen.insert((source, target)) {
                    edges.push(json!({
                        "source": source,
                        "target": target,
                        "kind": "calls",
                        "line": line,
                        "provenance": "heuristic",
                        "metadata": {
                            "synthesizedBy": "erlang-behaviour",
                            "via": format!("{module}:{name}/{arity}"),
                            "registeredAt": format!("{path}:{line}")
                        }
                    }));
                }
            }
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotated(source: &str) -> Value {
        let mut file = json!({});
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&crate::erlang_language()).unwrap();
        let tree = parser.parse(source, None).unwrap();
        annotate_erlang(&mut file, source, tree.root_node());
        file[KEY].clone()
    }

    #[test]
    fn annotation_counts_syntactic_arguments() {
        let source = "-module(a).\n\
            -callback init(fun((a, b) -> ok), #{k => v}) -> ok.\n\
            -callback 'Stop'() -> ok; (term()) -> ok.\n\
            f(M) ->\n\
            \x20   M:init(<<A, B>>, % note, with commas\n\
            \x20          $,),\n\
            \x20   \"X:no(1)\", % Y:no(1)\n\
            \x20   ?MODULE:no(1), a:no(2), M:F(1), ?M:no(), M:'no'(), M:no (1),\n\
            M:go().\n";
        assert_eq!(
            annotated(source),
            json!({"callbacks": [["init", 2], ["Stop", 0]],
                   "dispatches": [["init", 2, 5], ["go", 0, 9]]})
        );
        assert_eq!(annotated("-module(a).\n"), Value::Null);
    }

    fn file(path: &str, functions: &[(&str, bool)]) -> (String, Value) {
        let module = path.trim_end_matches(".erl");
        let mut nodes = vec![json!({"id":module, "kind":"namespace", "name":module,
            "language":"erlang", "startLine":1, "endLine":1})];
        nodes.extend(functions.iter().map(|(name, exported)| {
            json!({"id":format!("{module}:{name}"), "kind":"function", "name":name,
                "language":"erlang", "isExported":exported, "startLine":2, "endLine":9})
        }));
        (path.into(), json!({ "nodes": nodes }))
    }

    fn implements(source: &str, target: &str) -> Link {
        json!({"source":source, "target":target, "kind":"implements"}).into()
    }

    fn project() -> (Files, Vec<Vec<Link>>) {
        let mut files = Files::from([
            file("b.erl", &[]),
            file("x.erl", &[("init", true)]),
            file("y.erl", &[("init", false)]),
            file("s.erl", &[("run", true)]),
        ]);
        files.get_mut("b.erl").unwrap()[KEY] = json!({"callbacks": [["init", 1]]});
        files.get_mut("s.erl").unwrap()[KEY] =
            json!({"dispatches": [["init", 1, 3], ["init", 1, 4], ["init", 2, 5]]});
        (
            files,
            vec![vec![implements("x", "b"), implements("y", "b")]],
        )
    }

    #[test]
    fn dispatch_reaches_exported_implementations_once() {
        let (files, resolved) = project();
        assert_eq!(
            edges(&files, &resolved),
            [
                json!({"source":"s:run", "target":"x:init", "kind":"calls", "line":3,
                "provenance":"heuristic", "metadata":{"synthesizedBy":"erlang-behaviour",
                    "via":"b:init/1", "registeredAt":"s.erl:3"}})
            ]
        );
    }

    #[test]
    fn ambiguous_callbacks_and_wide_behaviours_get_no_edge() {
        let (mut files, mut resolved) = project();
        for i in 0..FANOUT_CAP {
            let path = format!("m{i}.erl");
            files.extend([file(&path, &[("init", true)])]);
            resolved[0].push(implements(&format!("m{i}"), "b"));
        }
        assert!(edges(&files, &resolved).is_empty());
        resolved[0].pop();
        assert_eq!(edges(&files, &resolved).len(), FANOUT_CAP);
        // A second declaring behaviour counts even without implementers.
        files.extend([file("c.erl", &[])]);
        files.get_mut("c.erl").unwrap()[KEY] = json!({"callbacks": [["init", 1]]});
        assert!(edges(&files, &resolved).is_empty());
    }
}
