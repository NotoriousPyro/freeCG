// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Project decoded files and their resolved references into one immutable view.
use crate::{check, storage};
use freecg_contracts::{Direction, Edge, Error, Id, Node, Reader, Result, View};
use freecg_extraction::resolve::resolve;
use rusqlite::{params, Connection, Statement};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::AtomicBool;

pub struct NativeGraph {
    view: View,
    pub(crate) unresolved: BTreeMap<String, Vec<Value>>,
    nodes: BTreeMap<Id, Node>,
    outgoing: BTreeMap<Id, Vec<Edge>>,
    incoming: BTreeMap<Id, Vec<Edge>>,
}

// Use the reader's JSON encoder for byte-identical escaping and field order.
// The two list columns contain JSON text, so json_object must quote them.
const ATTRIBUTES: &str = "SELECT json_object(
    'qualified_name',?1,'language',?2,'end_line',?3,'end_column',?4,
    'docstring',?5,'signature',?6,'visibility',?7,'is_exported',?8,
    'is_async',?9,'is_static',?10,'is_abstract',?11,
    'decorators',?12,'type_parameters',?13,'return_type',?14)";

fn coordinate(value: &Value) -> Result<Option<u32>> {
    if value.is_null() {
        return Ok(None);
    }
    let number = value.as_u64().ok_or(Error::Corrupt)?;
    Ok(Some(u32::try_from(number).map_err(|_| Error::Corrupt)?))
}

fn json_text(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| value.to_string())
}

fn project_node(stmt: &mut Statement<'_>, raw: &Value) -> Result<Option<Node>> {
    // Match the required-field filter before storeFileBundle.
    let required = |key: &str| raw[key].as_str().unwrap_or_default();
    let [id, kind, name, file, language] =
        ["id", "kind", "name", "filePath", "language"].map(required);
    if [id, kind, name, file, language].contains(&"") {
        return Ok(None);
    }
    let flag = |key: &str| raw[key].as_bool().unwrap_or(false);
    let attributes = stmt
        .query_row(
            params![
                raw["qualifiedName"].as_str().unwrap_or(name),
                language,
                coordinate(&raw["endLine"])?.unwrap_or_default(),
                coordinate(&raw["endColumn"])?.unwrap_or_default(),
                raw["docstring"].as_str(),
                raw["signature"].as_str(),
                raw["visibility"].as_str(),
                flag("isExported"),
                flag("isAsync"),
                flag("isStatic"),
                flag("isAbstract"),
                json_text(&raw["decorators"]),
                json_text(&raw["typeParameters"]),
                raw["returnType"].as_str(),
            ],
            |row| row.get(0),
        )
        .map_err(storage)?;
    Ok(Some(Node {
        id: id.into(),
        kind: kind.into(),
        name: name.into(),
        file: file.into(),
        line: coordinate(&raw["startLine"])?.unwrap_or_default(),
        column: coordinate(&raw["startColumn"])?.unwrap_or_default(),
        attributes,
    }))
}

fn metadata(value: &Value) -> Option<String> {
    // Match JSON.stringify order. One sequence fits every synthesizer of the reference.
    const SYNTHESIZED: &[&str] = &[
        "synthesizedBy",
        "event",
        "via",
        "field",
        "optionPath",
        "route",
        "requestType",
        "viaSuffix",
        "componentName",
        "registeredAt",
    ];
    const RESOLVED: &[&str] = &["confidence", "resolvedBy", "refName", "refKind", "fnRef"];
    if let Some(map) = value.as_object() {
        let order = if map.contains_key("synthesizedBy") {
            SYNTHESIZED
        } else {
            RESOLVED
        };
        let fields: Vec<_> = order
            .iter()
            .filter_map(|k| Some(format!(r#""{k}":{}"#, map.get(*k)?)))
            .collect();
        if !fields.is_empty() && fields.len() == map.len() {
            return Some(format!("{{{}}}", fields.join(",")));
        }
    }
    json_text(value)
}

impl NativeGraph {
    pub fn build(view: View, files: &BTreeMap<String, Value>) -> Result<Self> {
        Self::with_compiler_edges(view, files, Vec::new())
    }
    pub fn with_compiler_edges(
        view: View,
        files: &BTreeMap<String, Value>,
        links: Vec<Edge>,
    ) -> Result<Self> {
        let db = Connection::open_in_memory().map_err(storage)?;
        let mut stmt = db.prepare(ATTRIBUTES).map_err(storage)?;
        let mut nodes = BTreeMap::new();
        let mut extraction = Vec::new();
        for file in files.values() {
            let mut local = HashSet::new();
            for raw in file["nodes"].as_array().ok_or(Error::Corrupt)? {
                if let Some(node) = project_node(&mut stmt, raw)? {
                    local.insert(node.id.clone());
                    nodes.insert(node.id.clone(), node);
                }
            }
            for edge in file["edges"].as_array().ok_or(Error::Corrupt)? {
                if edge["source"].as_str().is_some_and(|id| local.contains(id))
                    && edge["target"].as_str().is_some_and(|id| local.contains(id))
                {
                    extraction.push(edge);
                }
            }
        }

        let resolution = resolve(files);
        for (id, name) in &resolution.renames {
            if let Some(node) = nodes.get_mut(id) {
                node.name.clone_from(name);
            }
        }
        let mut outgoing: BTreeMap<Id, Vec<Edge>> = BTreeMap::new();
        let mut incoming: BTreeMap<Id, Vec<Edge>> = BTreeMap::new();
        let mut seen = HashSet::new();
        // idx_edges_identity and INSERT OR IGNORE keep the first row per site,
        // including sites where both coordinates are absent.
        for raw in extraction.into_iter().chain(&resolution.edges) {
            let source = raw["source"].as_str().ok_or(Error::Corrupt)?;
            let target = raw["target"].as_str().ok_or(Error::Corrupt)?;
            if !nodes.contains_key(source) || !nodes.contains_key(target) {
                continue;
            }
            let kind = raw["kind"].as_str().ok_or(Error::Corrupt)?;
            let line = coordinate(&raw["line"])?;
            let column = coordinate(&raw["column"])?;
            if !seen.insert((source, target, kind, line, column)) {
                continue;
            }
            let edge = Edge {
                source: source.into(),
                target: target.into(),
                kind: kind.into(),
                line,
                column,
                metadata: metadata(&raw["metadata"]),
                provenance: raw["provenance"].as_str().map(str::to_owned),
            };
            outgoing
                .entry(source.into())
                .or_default()
                .push(edge.clone());
            incoming.entry(target.into()).or_default().push(edge);
        }
        for edge in &links {
            if nodes.contains_key(&edge.source)
                && nodes.contains_key(&edge.target)
                && seen.insert((
                    &edge.source,
                    &edge.target,
                    &edge.kind,
                    edge.line,
                    edge.column,
                ))
            {
                outgoing
                    .entry(edge.source.clone())
                    .or_default()
                    .push(edge.clone());
                incoming
                    .entry(edge.target.clone())
                    .or_default()
                    .push(edge.clone());
            }
        }
        for edges in outgoing.values_mut() {
            Direction::Outgoing.sort(edges);
        }
        for edges in incoming.values_mut() {
            Direction::Incoming.sort(edges);
        }
        Ok(Self {
            unresolved: resolution.unresolved,
            view,
            nodes,
            outgoing,
            incoming,
        })
    }

    pub fn ids(&self) -> Vec<Id> {
        self.nodes.keys().cloned().collect()
    }
}

impl Reader for NativeGraph {
    fn view(&self) -> &View {
        &self.view
    }

    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        check(cancel)?;
        ids.iter()
            .map(|id| {
                check(cancel)?;
                Ok(self.nodes.get(id).cloned())
            })
            .collect()
    }

    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        check(cancel)?;
        let index = match direction {
            Direction::Incoming => &self.incoming,
            Direction::Outgoing => &self.outgoing,
        };
        let mut slots = Vec::with_capacity(ids.len());
        for id in ids {
            check(cancel)?;
            let mut slot = Vec::new();
            if let Some(edges) = index.get(id) {
                slot.reserve(edges.len());
                for chunk in edges.chunks(256) {
                    check(cancel)?;
                    slot.extend_from_slice(chunk);
                }
            }
            slots.push(slot);
        }
        check(cancel)?;
        Ok(slots)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_sqlite_rows_and_reader_slots() {
        let file = json!({
            "nodes": [
                {"id":"a","kind":"file","name":"a.ts","language":"typescript","filePath":"a.ts"},
                {"id":"b","kind":"function","name":"f","language":"typescript","filePath":"a.ts",
                 "qualifiedName":"f","isExported":true,"typeParameters":["T"]}
            ],
            "edges": [
                {"source":"a","target":"b","kind":"contains","provenance":"tree-sitter"},
                {"source":"a","target":"b","kind":"contains"},
                {"source":"a","target":"missing","kind":"contains"}
            ],
            "unresolvedReferences": [
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":4},
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":0},
                {"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":5,"column":0}
            ]
        });
        let view = View {
            repository: "test".into(),
            generation: 1,
        };
        let graph = NativeGraph::build(view, &BTreeMap::from([("a.ts".into(), file)])).unwrap();
        let cancel = AtomicBool::new(false);
        let ids = ["b", "missing", "b"].map(String::from);
        let nodes = graph.nodes(&ids, &cancel).unwrap();
        assert_eq!(nodes[0], nodes[2]);
        assert!(nodes[1].is_none());
        assert_eq!(
            nodes[0].as_ref().unwrap().attributes,
            r#"{"qualified_name":"f","language":"typescript","end_line":0,"end_column":0,"docstring":null,"signature":null,"visibility":null,"is_exported":1,"is_async":0,"is_static":0,"is_abstract":0,"decorators":null,"type_parameters":"[\"T\"]","return_type":null}"#
        );
        let slots = graph.edges(&ids, Direction::Incoming, &cancel).unwrap();
        assert_eq!(slots[0], slots[2]);
        assert!(slots[1].is_empty());
        let outgoing = graph
            .edges(&graph.ids(), Direction::Outgoing, &cancel)
            .unwrap();
        assert_eq!(outgoing[0], slots[0]);
        assert_eq!(slots[0].len(), 3);
        assert_eq!(slots[0][0].column, Some(0));
        assert_eq!(slots[0][1].column, Some(4));
        assert_eq!(
            slots[0][0].metadata.as_deref(),
            Some(r#"{"confidence":0.9,"resolvedBy":"exact-match","refName":"f"}"#)
        );
        assert_eq!(slots[0][2].provenance.as_deref(), Some("tree-sitter"));
        let stopped = AtomicBool::new(true);
        assert_eq!(graph.nodes(&[], &stopped), Err(Error::Cancelled));
        assert_eq!(
            graph.edges(&ids, Direction::Outgoing, &stopped),
            Err(Error::Cancelled)
        );
    }
}
