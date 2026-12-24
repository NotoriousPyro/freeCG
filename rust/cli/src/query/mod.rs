// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Read-only graph queries for the experimental native CLI.
//!
//! Results hold v1 nodes and edges, so `attributes` and `metadata` stay encoded
//! JSON strings. Nodes of Lean get two more fields, see `name_lean`. Search scans the supplied catalog. It shares the
//! contracts ranking but not the backend BM25 scores, so order can differ from
//! an indexed backend.
use freecg_contracts::{
    search::{fuzzy_score, phrases, rank, Candidate},
    Direction, Error, Id, Node, Reader, Result,
};
use freecg_overlay::catalog::Symbol;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

const BATCH: usize = 256;

/// `ids` is the complete node catalog of the reader's view, used by `search`.
/// The other commands take one opaque ID as `argument`. An unknown ID gives a
/// null `node`, or empty arrays for `callers` and `callees`. There `nodes[i]`
/// is the opposite end of `edges[i]`, repeated or null as the graph has it.
pub(crate) fn run(
    reader: &dyn Reader,
    ids: &[String],
    command: &str,
    argument: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value> {
    check(cancel)?;
    let mut out = match command {
        "search" => {
            let found = search(reader, ids, argument, limit, cancel)?;
            Ok(json!({ "nodes": found }))
        }
        "node" => {
            let node = nodes(reader, &[argument.to_owned()], cancel)?.pop();
            Ok(json!({ "node": node.flatten() }))
        }
        "callers" => calls(reader, argument, Direction::Incoming, limit, cancel),
        "callees" => calls(reader, argument, Direction::Outgoing, limit, cancel),
        _ => Err(Error::Unsupported),
    }?;
    name_lean(&mut out);
    Ok(out)
}

/// Add how Lean itself names a node: `declaration` is `theorem` where the kind is
/// `function`, and `full_name` is `A.b`.
pub(crate) fn name_lean(out: &mut Value) {
    let (one, many) = (out.get("node").is_some(), out.get("nodes").is_some());
    let one = one.then(|| out["node"].take());
    let mut many = many.then(|| out["nodes"].take());
    let named = |mut value: Value| {
        let node = serde_json::from_value::<Node>(value.clone());
        let symbol = node.ok().and_then(|node| Symbol::try_from(node).ok());
        if let Some(symbol) = symbol.filter(|s| s.detail.language == "lean") {
            value["full_name"] = symbol.shown_name().into();
            if symbol.shown_kind() != symbol.kind {
                value["declaration"] = symbol.shown_kind().into();
            }
        }
        value
    };
    if let Some(one) = one {
        out["node"] = named(one);
    }
    if let Some(rows) = many.as_mut().and_then(Value::as_array_mut) {
        rows.iter_mut().for_each(|row| *row = named(row.take()));
    }
    if let Some(many) = many {
        out["nodes"] = many;
    }
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// One bounded read. Callers must not pass more than BATCH IDs.
fn nodes(reader: &dyn Reader, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
    check(cancel)?;
    let rows = reader.nodes(ids, cancel)?;
    check(cancel)?;
    if rows.len() != ids.len() {
        return Err(Error::Corrupt);
    }
    Ok(rows)
}

/// The links that `callers` and `callees` list, the same as in the MCP tools. A theorem that
/// names a function in its statement refers to it and calls nothing. Calls come first.
pub(crate) const USES: [&str; 4] = ["calls", "imports", "instantiates", "references"];

fn calls(
    reader: &dyn Reader,
    id: &str,
    direction: Direction,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value> {
    if limit == 0 {
        return Ok(json!({ "edges": [], "nodes": [] }));
    }
    let mut slots = reader.edges(&[id.to_owned()], direction, cancel)?;
    check(cancel)?;
    let mut edges = match (slots.pop(), slots.is_empty()) {
        (Some(edges), true) => edges,
        _ => return Err(Error::Corrupt),
    };
    edges.retain(|e| USES.contains(&e.kind.as_str()));
    direction.sort(&mut edges);
    edges.truncate(limit);
    let ends: Vec<Id> = edges
        .iter()
        .map(|e| direction.endpoints(e).1.to_owned())
        .collect();
    let mut found = Vec::with_capacity(ends.len());
    for batch in ends.chunks(BATCH) {
        found.extend(nodes(reader, batch, cancel)?);
    }
    Ok(json!({ "edges": edges, "nodes": found }))
}

/// Keeps at most `limit` nodes between batches, all from the best tier so far:
/// token match, then substring, then typo. Weaker tiers are only fallbacks.
fn search(
    reader: &dyn Reader,
    ids: &[Id],
    query: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Node>> {
    let lower = query.to_lowercase();
    let wanted = phrases(&lower);
    if wanted.is_empty() || limit == 0 {
        return Ok(vec![]);
    }
    let mut best = u8::MAX;
    let mut top: Vec<(f64, Node)> = Vec::new();
    for batch in ids.chunks(BATCH) {
        let mut candidates = Vec::new();
        let mut rows = HashMap::new();
        for node in nodes(reader, batch, cancel)? {
            // A catalog ID without a node breaks the snapshot contract.
            let node = node.ok_or(Error::Corrupt)?;
            let Some((tier, relevance)) = relevance(&node, query, &lower, &wanted)? else {
                continue;
            };
            if tier > best {
                continue;
            }
            if tier < best {
                best = tier;
                top.clear();
                candidates.clear();
                rows.clear();
            }
            candidates.push(Candidate {
                id: node.id.clone(),
                name: node.name.clone(),
                kind: node.kind.clone(),
                path: node.file.clone(),
                relevance,
            });
            rows.insert(node.id.clone(), node);
        }
        // Scores do not depend on other rows, so batches can be ranked alone.
        for (id, score) in rank(candidates, query, usize::MAX)? {
            // A repeated catalog ID has already been taken from the map.
            if let Some(node) = rows.remove(&id) {
                top.push((score, node));
            }
        }
        top.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        top.dedup_by(|a, b| a.1.id == b.1.id);
        top.truncate(limit);
    }
    Ok(top.into_iter().map(|(_, node)| node).collect())
}

/// Tier and text score. Weights follow the SQLite full-text columns.
fn relevance(
    node: &Node,
    query: &str,
    lower: &str,
    wanted: &[Vec<&str>],
) -> Result<Option<(u8, f64)>> {
    let attributes: Value = serde_json::from_str(&node.attributes).map_err(|_| Error::Corrupt)?;
    let text = |key: &str| {
        attributes
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase()
    };
    let name = node.name.to_lowercase();
    let qualified = text("qualified_name");
    let (signature, docstring) = (text("signature"), text("docstring"));
    let fields = [
        (20.0, words(&name)),
        (5.0, words(&qualified)),
        (2.0, words(&signature)),
        (1.0, words(&docstring)),
    ];
    let score: f64 = wanted
        .iter()
        .filter_map(|phrase| {
            let field = fields.iter().find(|(_, text)| has_phrase(text, phrase));
            field.map(|(weight, _)| weight)
        })
        .sum();
    if score > 0.0 {
        return Ok(Some((0, score)));
    }
    if query.chars().count() >= 2 {
        if name.contains(lower) {
            return Ok(Some((1, 0.8)));
        }
        if qualified.contains(lower) {
            return Ok(Some((1, 0.7)));
        }
    }
    Ok(fuzzy_score(&node.name, query).map(|score| (2, score)))
}

/// Unlike `search::terms`, keeps words such as "or" that are operators only in queries.
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Adjacent whole tokens, of which only the last may be a prefix.
fn has_phrase(text: &[&str], phrase: &[&str]) -> bool {
    let Some((last, head)) = phrase.split_last() else {
        return false;
    };
    text.windows(phrase.len())
        .any(|w| w[..head.len()] == *head && w[head.len()].starts_with(last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freecg_contracts::{Edge, View};
    use std::sync::Mutex;

    struct Graph {
        view: View,
        nodes: Vec<Node>,
        edges: Vec<Edge>,
        batches: Mutex<Vec<usize>>,
        cancel_on_read: bool,
    }

    impl Reader for Graph {
        fn view(&self) -> &View {
            &self.view
        }
        fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
            self.batches.lock().unwrap().push(ids.len());
            if self.cancel_on_read {
                cancel.store(true, Ordering::Relaxed);
            }
            Ok(ids
                .iter()
                .map(|id| self.nodes.iter().find(|n| n.id == *id).cloned())
                .collect())
        }
        fn edges(&self, ids: &[Id], d: Direction, _: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
            Ok(ids
                .iter()
                .map(|id| {
                    let own = self.edges.iter().filter(|e| d.endpoints(e).0 == id);
                    own.cloned().collect()
                })
                .collect())
        }
    }

    fn node(id: &str, name: &str) -> Node {
        Node {
            id: id.into(),
            kind: "function".into(),
            name: name.into(),
            file: "src/f.ts".into(),
            line: 1,
            column: 0,
            attributes: json!({ "qualified_name": format!("Owner::{name}") }).to_string(),
        }
    }

    fn edge(source: &str, target: &str, kind: &str, line: u32) -> Edge {
        Edge {
            source: source.into(),
            target: target.into(),
            kind: kind.into(),
            line: Some(line),
            column: None,
            metadata: None,
            provenance: None,
        }
    }

    fn graph(nodes: Vec<Node>, edges: Vec<Edge>) -> Graph {
        Graph {
            view: View {
                repository: "repo".into(),
                generation: 1,
            },
            nodes,
            edges,
            batches: Mutex::default(),
            cancel_on_read: false,
        }
    }

    fn query(g: &Graph, command: &str, argument: &str, limit: usize) -> Result<Value> {
        let ids: Vec<Id> = g.nodes.iter().map(|n| n.id.clone()).collect();
        run(g, &ids, command, argument, limit, &AtomicBool::new(false))
    }

    fn list(value: &Value, array: &str, field: &str) -> Vec<Value> {
        let rows = value[array].as_array().unwrap();
        rows.iter().map(|row| row[field].clone()).collect()
    }

    #[test]
    fn search_ranks_exact_names_and_breaks_ties_by_id() {
        let g = graph(
            vec![
                node("d", "parseFile"),
                node("c", "parse"),
                node("b", "parse"),
                node("a", "other"),
            ],
            vec![],
        );
        let all = query(&g, "search", "Parse", 10).unwrap();
        assert_eq!(list(&all, "nodes", "id"), ["b", "c", "d"]);
        let one = query(&g, "search", "parse", 1).unwrap();
        assert_eq!(list(&one, "nodes", "id"), ["b"]);
    }

    #[test]
    fn search_falls_back_to_substring_then_typo() {
        let g = graph(vec![node("a", "target"), node("b", "myTarget")], vec![]);
        for (text, expected) in [
            ("target", vec!["a"]),
            ("arget", vec!["a", "b"]),
            ("targte", vec!["a"]),
            ("unrelated", vec![]),
            ("::", vec![]),
        ] {
            let found = query(&g, "search", text, 10).unwrap();
            assert_eq!(list(&found, "nodes", "id"), expected, "{text}");
        }
    }

    #[test]
    fn better_tier_in_a_later_batch_replaces_earlier_matches() {
        let mut nodes: Vec<_> = (0..BATCH)
            .map(|i| node(&format!("n{i:03}"), "myTarget"))
            .collect();
        nodes.push(node("z", "target"));
        let g = graph(nodes, vec![]);
        let found = query(&g, "search", "target", 10).unwrap();
        assert_eq!(list(&found, "nodes", "id"), ["z"]);
        assert_eq!(*g.batches.lock().unwrap(), [BATCH, 1]);
    }

    #[test]
    fn search_handles_repeated_and_missing_catalog_ids() {
        let g = graph(vec![node("a", "target")], vec![]);
        let cancel = AtomicBool::new(false);
        let repeated = vec!["a".to_owned(); BATCH + 2];
        let found = run(&g, &repeated, "search", "target", 10, &cancel).unwrap();
        assert_eq!(list(&found, "nodes", "id"), ["a"]);
        let missing = ["gone".to_owned()];
        assert_eq!(
            run(&g, &missing, "search", "target", 10, &cancel),
            Err(Error::Corrupt)
        );
    }

    #[test]
    fn phrases_need_adjacent_tokens() {
        assert!(has_phrase(&["foo", "barbell"], &["foo", "bar"]));
        assert!(!has_phrase(&["foobar", "bar"], &["foo", "bar"]));
        assert!(!has_phrase(&["foo"], &["foo", "bar"]));
    }

    #[test]
    fn node_is_opaque_and_lossless() {
        let g = graph(vec![node("a:1/x", "target")], vec![]);
        let found = query(&g, "node", "a:1/x", 0).unwrap();
        assert_eq!(found["node"], json!(g.nodes[0]));
        let absent = query(&g, "node", "target", 10).unwrap();
        assert_eq!(absent, json!({ "node": null }));
    }

    #[test]
    fn calls_keep_repeats_order_and_missing_ends() {
        let g = graph(
            vec![node("a", "a"), node("b", "b"), node("c", "c")],
            vec![
                edge("a", "gone", "calls", 1),
                edge("a", "c", "calls", 10),
                edge("a", "b", "calls", 9),
                edge("a", "b", "calls", 2),
                edge("a", "b", "calls", 2),
                edge("a", "b", "references", 1),
                edge("a", "b", "contains", 1),
            ],
        );
        let out = query(&g, "callees", "a", 10).unwrap();
        assert_eq!(list(&out, "edges", "line"), [2, 2, 9, 10, 1, 1]);
        assert_eq!(
            list(&out, "nodes", "id"),
            [
                json!("b"),
                json!("b"),
                json!("b"),
                json!("c"),
                Value::Null,
                json!("b")
            ]
        );
        let cut = query(&g, "callees", "a", 2).unwrap();
        assert_eq!(list(&cut, "edges", "line"), [2, 2]);
        assert_eq!(list(&cut, "nodes", "id"), ["b", "b"]);
        let incoming = query(&g, "callers", "b", 10).unwrap();
        assert_eq!(list(&incoming, "edges", "line"), [2, 2, 9, 1]);
        assert_eq!(list(&incoming, "nodes", "id"), ["a", "a", "a", "a"]);
        for (id, limit) in [("absent", 10), ("a", 0)] {
            let empty = query(&g, "callees", id, limit).unwrap();
            assert_eq!(empty, json!({ "edges": [], "nodes": [] }));
        }
    }

    #[test]
    fn call_ends_are_read_in_bounded_batches() {
        let edges = (0..BATCH as u32 + 1).map(|i| edge("a", "b", "calls", i));
        let g = graph(vec![node("a", "a"), node("b", "b")], edges.collect());
        let out = query(&g, "callees", "a", usize::MAX).unwrap();
        assert_eq!(out["nodes"].as_array().unwrap().len(), BATCH + 1);
        assert_eq!(*g.batches.lock().unwrap(), [BATCH, 1]);
    }

    #[test]
    fn cancellation_and_unknown_commands_fail() {
        let mut g = graph(
            vec![node("a", "a"), node("b", "b")],
            vec![edge("a", "b", "calls", 1)],
        );
        assert_eq!(query(&g, "impact", "a", 10), Err(Error::Unsupported));
        let ids = ["a".to_owned()];
        for command in ["search", "node", "callers", "callees"] {
            let cancelled = AtomicBool::new(true);
            let result = run(&g, &ids, command, "a", 10, &cancelled);
            assert_eq!(result, Err(Error::Cancelled), "{command}");
        }
        assert!(g.batches.lock().unwrap().is_empty());
        g.cancel_on_read = true;
        for command in ["search", "node", "callees"] {
            assert_eq!(
                query(&g, command, "a", 10),
                Err(Error::Cancelled),
                "{command}"
            );
        }
    }

    #[test]
    fn lean_nodes_say_what_they_are() {
        let mut theorem = node("a", "fine");
        theorem.attributes = json!({"qualified_name": "Box::fine", "language": "lean",
            "end_line": 1, "signature": "theorem Box.fine : 1 = 1"})
        .to_string();
        let g = graph(vec![theorem, node("b", "fine")], vec![]);
        let found = query(&g, "node", "a", 1).unwrap()["node"].take();
        assert_eq!(found["declaration"], "theorem");
        assert_eq!(
            (&found["kind"], &found["full_name"]),
            (&"function".into(), &"Box.fine".into())
        );
        let other = query(&g, "node", "b", 1).unwrap()["node"].take();
        assert!(other.get("full_name").is_none() && other["id"] == "b");
    }
}
