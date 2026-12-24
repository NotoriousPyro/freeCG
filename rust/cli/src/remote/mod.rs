// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Remote graph queries over the server's JSON requests.
//!
//! Results match the local query shapes, except that the server omits node
//! `attributes` and edge `metadata`, so those fields are absent here too.
//! The transport is supplied by the caller and carries one inner request.
use serde_json::{json, Value};
use std::collections::HashSet;

/// Search limits are the server's. It also rejects an edge request above 256
/// rows of any kind, so a larger call limit only matches the local interface.
const MAX_HITS: usize = 50;
const MAX_QUERY: usize = 256;
const MAX_EDGES: usize = 1000;
const BATCH: usize = 64;
/// Encoded ID bytes per request, leaving room for the envelope in a 16 KiB frame.
const BATCH_BYTES: usize = 12 * 1024;

type Check = fn(&Value) -> bool;
const VIEW: &[(&str, Check)] = &[
    ("repository", Value::is_string),
    ("generation", Value::is_u64),
];
const HIT: &[(&str, Check)] = &[("id", Value::is_string), ("score", Value::is_number)];
const NODE: &[(&str, Check)] = &[
    ("id", Value::is_string),
    ("kind", Value::is_string),
    ("name", Value::is_string),
    ("file", Value::is_string),
    ("line", position),
    ("column", position),
];
const EDGE: &[(&str, Check)] = &[
    ("source", Value::is_string),
    ("target", Value::is_string),
    ("kind", Value::is_string),
    ("line", |v| v.is_null() || position(v)),
    ("column", |v| v.is_null() || position(v)),
    ("provenance", |v| v.is_null() || v.is_string()),
];

/// `send` takes one inner request without a token and returns the decoded
/// reply. `node` ignores `limit`. For calls, `nodes[i]` is the opposite end of
/// `edges[i]`, repeated or null as the graph has it.
pub(crate) fn run(
    repository: &str,
    generation: u64,
    command: &str,
    argument: &str,
    limit: usize,
    send: impl FnMut(Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let mut remote = Remote {
        repository,
        generation,
        send,
    };
    match command {
        "search" => remote.search(argument, limit),
        "node" => {
            let mut found = remote.nodes(&[argument.to_owned()])?;
            Ok(json!({ "node": found.pop() }))
        }
        "callers" => remote.calls(argument, true, limit),
        "callees" => remote.calls(argument, false, limit),
        _ => Err("unsupported remote command".into()),
    }
}

/// Visible repositories and generations for the authenticated principal.
pub(crate) fn list(mut send: impl FnMut(Value) -> Result<Value, String>) -> Result<Value, String> {
    let reply = send(json!({ "op": "list" }))?;
    let rows = reply.as_array().ok_or_else(|| invalid("list"))?;
    rows.iter().map(|row| project(row, VIEW, "list")).collect()
}

struct Remote<'a, F> {
    repository: &'a str,
    generation: u64,
    send: F,
}

impl<F: FnMut(Value) -> Result<Value, String>> Remote<'_, F> {
    /// Adds the pinned view to a request and expects an array of rows.
    fn rows(&mut self, mut request: Value) -> Result<Vec<Value>, String> {
        request["repository"] = json!(self.repository);
        request["generation"] = json!(self.generation);
        match (self.send)(request)? {
            Value::Array(rows) => Ok(rows),
            Value::Object(reply) if reply.contains_key("error") => {
                Err("server rejected the request".into())
            }
            _ => Err(invalid("rows")),
        }
    }

    fn search(&mut self, query: &str, limit: usize) -> Result<Value, String> {
        supported(limit, MAX_HITS)?;
        if query.len() > MAX_QUERY {
            return Err(format!("remote search text exceeds {MAX_QUERY} bytes"));
        }
        let hits = self.rows(json!({ "op": "search", "query": query, "limit": limit }))?;
        if hits.len() > limit {
            return Err(invalid("search count"));
        }
        let mut seen = HashSet::new();
        let mut ids = Vec::with_capacity(hits.len());
        for hit in &hits {
            let id = text(&project(hit, HIT, "search hit")?, "id");
            if !seen.insert(id.clone()) {
                return Err(invalid("repeated search ID"));
            }
            ids.push(id);
        }
        let nodes = self.nodes(&ids)?;
        // Both requests name one immutable generation, so every hit has a node.
        if nodes.iter().any(Value::is_null) {
            return Err(invalid("missing search node"));
        }
        Ok(json!({ "nodes": nodes }))
    }

    fn calls(&mut self, id: &str, incoming: bool, limit: usize) -> Result<Value, String> {
        supported(limit, MAX_EDGES)?;
        let mut slots = self.rows(json!({ "op": "edges", "ids": [id], "incoming": incoming }))?;
        let rows = match (slots.pop(), slots.is_empty()) {
            (Some(Value::Array(rows)), true) => rows,
            _ => return Err(invalid("edge slots")),
        };
        let (near, far) = if incoming {
            ("target", "source")
        } else {
            ("source", "target")
        };
        // The server has already sorted the slot. Keep its order and repeats.
        let mut edges = Vec::new();
        for row in &rows {
            let edge = project(row, EDGE, "edge")?;
            if edge[near] != id {
                return Err(invalid("edge endpoint"));
            }
            if crate::query::USES.iter().any(|kind| edge["kind"] == *kind) {
                edges.push(edge);
            }
        }
        edges.truncate(limit);
        let ends: Vec<String> = edges.iter().map(|edge| text(edge, far)).collect();
        let nodes = self.nodes(&ends)?;
        Ok(json!({ "edges": edges, "nodes": nodes }))
    }

    /// One slot per ID in input order. An absent node is null.
    fn nodes(&mut self, ids: &[String]) -> Result<Vec<Value>, String> {
        let mut found = Vec::with_capacity(ids.len());
        let mut rest = ids;
        while !rest.is_empty() {
            let (batch, tail) = rest.split_at(batch_len(rest));
            rest = tail;
            let rows = self.rows(json!({ "op": "nodes", "ids": batch }))?;
            if rows.len() != batch.len() {
                return Err(invalid("node count"));
            }
            for (row, id) in rows.iter().zip(batch) {
                if row.is_null() {
                    found.push(Value::Null);
                    continue;
                }
                let node = project(row, NODE, "node")?;
                if node["id"] != id.as_str() {
                    return Err(invalid("node ID"));
                }
                found.push(node);
            }
        }
        Ok(found)
    }
}

/// Always at least one ID. The server decides whether one huge ID fits.
fn batch_len(ids: &[String]) -> usize {
    let mut bytes = 0;
    ids.iter()
        .take(BATCH)
        .take_while(|id| {
            bytes += json!(id).to_string().len() + 1;
            bytes <= BATCH_BYTES
        })
        .count()
        .max(1)
}

fn supported(limit: usize, max: usize) -> Result<(), String> {
    if (1..=max).contains(&limit) {
        return Ok(());
    }
    Err(format!("remote limit must be from 1 to {max}"))
}

/// Copies the known fields after checking each one. Unknown fields are dropped.
fn project(row: &Value, fields: &[(&str, Check)], what: &str) -> Result<Value, String> {
    let mut out = json!({});
    for (name, valid) in fields {
        let value = row.get(name).filter(|v| valid(v));
        out[*name] = value.ok_or_else(|| invalid(what))?.clone();
    }
    Ok(out)
}

fn position(value: &Value) -> bool {
    value.as_u64().is_some_and(|n| u32::try_from(n).is_ok())
}

/// For fields that `project` has already checked.
fn text(row: &Value, field: &str) -> String {
    row[field].as_str().unwrap_or_default().to_owned()
}

fn invalid(what: &str) -> String {
    format!("invalid server response: {what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str) -> Value {
        json!({ "id": id, "kind": "function", "name": id, "file": "a.ts", "line": 1, "column": 0 })
    }

    fn edge(source: &str, target: &str, kind: &str, line: u32) -> Value {
        json!({ "source": source, "target": target, "kind": kind, "line": line,
            "column": null, "provenance": null })
    }

    /// Replies in order and returns the requests that were sent.
    fn replay(
        command: &str,
        argument: &str,
        limit: usize,
        replies: Vec<Value>,
    ) -> (Result<Value, String>, Vec<Value>) {
        let mut sent = Vec::new();
        let mut replies = replies.into_iter();
        let result = run("repo", 7, command, argument, limit, |request| {
            sent.push(request);
            replies.next().ok_or_else(|| "no reply".into())
        });
        (result, sent)
    }

    /// Answers node requests from their IDs and anything else with `first`.
    fn hydrate(command: &str, limit: usize, first: Value) -> (Value, Vec<usize>) {
        let mut batches = Vec::new();
        let out = run("repo", 7, command, "a", limit, |request| {
            if request["op"] != "nodes" {
                return Ok(first.clone());
            }
            let ids = request["ids"].as_array().unwrap();
            assert!(request.to_string().len() < 16 * 1024);
            batches.push(ids.len());
            Ok(ids.iter().map(|id| node(id.as_str().unwrap())).collect())
        });
        (out.unwrap(), batches)
    }

    #[test]
    fn search_hydrates_hits_in_rank_order() {
        let hits = json!([{ "id": "b", "score": 2.5 }, { "id": "a", "score": 1 }]);
        let (out, sent) = replay(
            "search",
            "sum",
            2,
            vec![hits, json!([node("b"), node("a")])],
        );
        assert_eq!(out.unwrap(), json!({ "nodes": [node("b"), node("a")] }));
        assert_eq!(
            sent,
            [
                json!({ "op": "search", "repository": "repo", "generation": 7,
                    "query": "sum", "limit": 2 }),
                json!({ "op": "nodes", "repository": "repo", "generation": 7,
                    "ids": ["b", "a"] }),
            ]
        );
        let (out, sent) = replay("search", "none", 50, vec![json!([])]);
        assert_eq!(out.unwrap(), json!({ "nodes": [] }));
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn node_is_opaque_and_may_be_absent() {
        let mut extra = node("a:1/x");
        extra["unknown"] = json!(true);
        let (out, sent) = replay("node", "a:1/x", 0, vec![json!([extra])]);
        assert_eq!(out.unwrap(), json!({ "node": node("a:1/x") }));
        assert_eq!(sent[0]["ids"], json!(["a:1/x"]));
        let (out, _) = replay("node", "gone", 20, vec![json!([null])]);
        assert_eq!(out.unwrap(), json!({ "node": null }));
    }

    #[test]
    fn calls_keep_repeats_order_and_missing_ends() {
        let calls = [
            edge("a", "b", "calls", 2),
            edge("a", "b", "calls", 2),
            edge("a", "gone", "calls", 1),
        ];
        let mut slot = calls.to_vec();
        slot.push(edge("a", "c", "contains", 1));
        let ends = json!([node("b"), node("b"), null]);
        let (out, sent) = replay("callees", "a", 20, vec![json!([slot]), ends.clone()]);
        assert_eq!(out.unwrap(), json!({ "edges": calls, "nodes": ends }));
        assert_eq!(
            sent[0],
            json!({ "op": "edges", "repository": "repo", "generation": 7,
                "ids": ["a"], "incoming": false })
        );
        assert_eq!(sent[1]["ids"], json!(["b", "b", "gone"]));
    }

    #[test]
    fn callers_use_sources_and_limit_only_uses() {
        let slot = json!([[
            edge("x", "a", "contains", 1),
            edge("b", "a", "calls", 3),
            edge("c", "a", "calls", 4),
        ]]);
        let (out, sent) = replay("callers", "a", 1, vec![slot, json!([node("b")])]);
        assert_eq!(
            out.unwrap(),
            json!({ "edges": [edge("b", "a", "calls", 3)], "nodes": [node("b")] })
        );
        assert_eq!(sent[0]["incoming"], true);
        assert_eq!(sent[1]["ids"], json!(["b"]));
        let (out, sent) = replay("callers", "a", 1, vec![json!([[]])]);
        assert_eq!(out.unwrap(), json!({ "edges": [], "nodes": [] }));
        assert_eq!(sent.len(), 1);
    }

    #[test]
    fn endpoints_are_read_in_bounded_batches() {
        let slot: Vec<_> = (0..130).map(|i| edge("a", "b", "calls", i)).collect();
        let (out, batches) = hydrate("callees", 256, json!([slot]));
        assert_eq!(batches, [64, 64, 2]);
        assert_eq!(out["nodes"].as_array().unwrap().len(), 130);
        assert_eq!(out["edges"], json!(slot));

        // Long IDs shrink a batch so that its request fits in one frame.
        let long = "é\"".repeat(200);
        let slot: Vec<_> = (0..64).map(|i| edge("a", &long, "calls", i)).collect();
        let (out, batches) = hydrate("callees", 64, json!([slot]));
        assert!(batches.len() > 1);
        assert_eq!(batches.iter().sum::<usize>(), 64);
        assert_eq!(out["nodes"][63]["id"], json!(long));
        assert_eq!(batch_len(&["x".repeat(BATCH_BYTES * 2)]), 1);
    }

    #[test]
    fn list_checks_each_view() {
        let view = json!({ "repository": "repo", "generation": 7 });
        assert_eq!(list(|_| Ok(json!([view]))), Ok(json!([view])));
        for reply in [
            json!("token"),
            json!([{ "repository": "repo", "generation": -1 }]),
            json!([null]),
        ] {
            assert_eq!(
                list(|_| Ok(reply.clone())),
                Err("invalid server response: list".into())
            );
        }
    }

    #[test]
    fn unsupported_input_sends_nothing() {
        let long = "x".repeat(MAX_QUERY + 1);
        for (command, argument, limit) in [
            ("search", "a", 0),
            ("search", "a", 51),
            ("search", long.as_str(), 1),
            ("callers", "a", 0),
            ("callers", "a", 1001),
            ("callees", "a", 0),
            ("callees", "a", 1001),
            ("impact", "a", 1),
        ] {
            let (out, sent) = replay(command, argument, limit, vec![]);
            assert!(out.is_err(), "{command} {limit}");
            assert!(sent.is_empty(), "{command} {limit}");
        }
    }

    #[test]
    fn malformed_replies_fail() {
        let hit = json!({ "id": "a", "score": 1.0 });
        let with = |mut row: Value, field: &str, value: Value| {
            row[field] = value;
            row
        };
        let call = edge("a", "b", "calls", 1);
        let mut partial = node("a");
        partial.as_object_mut().unwrap().remove("file");
        for (command, replies) in [
            ("search", vec![json!({})]),
            ("search", vec![json!(["a"])]),
            ("search", vec![json!([{ "id": "a", "score": null }])]),
            ("search", vec![json!([hit, hit])]),
            ("search", vec![json!([hit, hit, hit])]),
            ("search", vec![json!([hit]), json!([null])]),
            ("search", vec![json!([hit]), json!([node("b")])]),
            ("node", vec![json!([])]),
            ("node", vec![json!([node("a"), node("a")])]),
            ("node", vec![json!([node("b")])]),
            ("node", vec![json!([partial])]),
            ("node", vec![json!([with(node("a"), "line", json!(-1))])]),
            (
                "node",
                vec![json!([with(node("a"), "column", json!(1u64 << 32))])],
            ),
            ("callees", vec![json!([])]),
            ("callees", vec![json!([null])]),
            ("callees", vec![json!([[], []])]),
            ("callees", vec![json!([[edge("b", "a", "calls", 1)]])]),
            (
                "callees",
                vec![json!([[with(call.clone(), "target", json!(5))]])],
            ),
            (
                "callees",
                vec![json!([[with(call.clone(), "provenance", json!(5))]])],
            ),
            ("callees", vec![json!([[call]]), json!([])]),
        ] {
            let count = replies.len();
            let (out, sent) = replay(command, "a", 2, replies.clone());
            let error = out.expect_err(command);
            assert!(error.starts_with("invalid server response"), "{replies:?}");
            assert_eq!(sent.len(), count, "{replies:?}");
        }
    }

    #[test]
    fn rejections_and_transport_errors_fail() {
        let (out, _) = replay("node", "a", 1, vec![json!({ "error": "request rejected" })]);
        assert_eq!(out, Err("server rejected the request".into()));
        let (out, _) = replay("node", "a", 1, vec![]);
        assert_eq!(out, Err("no reply".into()));
    }
}
