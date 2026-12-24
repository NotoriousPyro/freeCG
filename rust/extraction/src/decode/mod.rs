// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Turn the tables of a walker into the form that the rest of the crate reads.

use crate::value::{json, Map, Value};
use crate::walkers::tables::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// The node of this file at `index`, or the ID written in the row.
fn endpoint(out: &EmitOut, index: u32, id: StrRef) -> Result<&str, String> {
    let id = match index {
        NONE => id,
        _ => {
            out.tables
                .nodes
                .get(index as usize)
                .ok_or_else(|| format!("invalid node index {index}"))?
                .id
        }
    };
    required(out, id)
}

fn required(out: &EmitOut, at: StrRef) -> Result<&str, String> {
    out.arena.get(at).ok_or_else(|| "a row lacks a text".into())
}

fn list(out: &EmitOut, at: StrRef, item: &mut Value, key: &str) {
    if let Some(text) = out.arena.get(at) {
        item[key] = text.split('\0').collect();
    }
}

fn name(names: &[&'static str], code: u8) -> Result<&'static str, String> {
    names
        .get(code as usize)
        .copied()
        .ok_or_else(|| format!("invalid kind {code}"))
}

pub fn decode(file: &str, language: &str, out: &EmitOut) -> Result<Value, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let mut nodes = Vec::with_capacity(out.tables.nodes.len());
    for row in &out.tables.nodes {
        let mut node = json!({
            "id": required(out, row.id)?, "kind": name(&NODE_KINDS, row.kind)?,
            "name": required(out, row.name)?, "qualifiedName": required(out, row.qualified_name)?,
            "filePath": file, "language": language, "updatedAt": now,
            "startLine": row.start_line, "endLine": row.end_line,
            "startColumn": row.start_column, "endColumn": row.end_column,
        });
        for (at, key) in [
            (row.docstring, "docstring"),
            (row.signature, "signature"),
            (row.return_type, "returnType"),
        ] {
            if let Some(text) = out.arena.get(at) {
                node[key] = text.into();
            }
        }
        if row.visibility != 0 {
            node["visibility"] = name(&VISIBILITIES, row.visibility)?.into();
        }
        for (pair, key) in [
            (FLAG_IS_EXPORTED, "isExported"),
            (FLAG_IS_ASYNC, "isAsync"),
            (FLAG_IS_STATIC, "isStatic"),
            (FLAG_IS_ABSTRACT, "isAbstract"),
        ] {
            if let Some(value) = row.flags.get(pair) {
                node[key] = value.into();
            }
        }
        list(out, row.decorators, &mut node, "decorators");
        list(out, row.type_parameters, &mut node, "typeParameters");
        if let Some(extra) = out.arena.get(row.extra_json) {
            let props: Map = serde_json::from_str(extra).map_err(|e| e.to_string())?;
            for (key, value) in props {
                node[key] = value;
            }
        }
        nodes.push(node);
    }

    let mut edges = Vec::with_capacity(out.tables.edges.len());
    for row in &out.tables.edges {
        let mut edge = json!({
            "source": endpoint(out, row.source_idx, row.source_id_str)?,
            "target": endpoint(out, row.target_idx, row.target_id_str)?,
            "kind": name(&EDGE_KINDS, row.kind)?,
        });
        for (value, key) in [(row.line, "line"), (row.column, "column")] {
            if value != NONE {
                edge[key] = value.into();
            }
        }
        if row.provenance != 0 {
            edge["provenance"] = name(&PROVENANCES, row.provenance)?.into();
        }
        if let Some(metadata) = out.arena.get(row.metadata_json) {
            edge["metadata"] = serde_json::from_str(metadata).map_err(|e| e.to_string())?;
        }
        edges.push(edge);
    }

    let mut refs = Vec::with_capacity(out.tables.refs.len());
    for (row, with_file) in &out.tables.refs {
        let kind = match row.kind {
            FUNCTION_REF_CODE => "function_ref",
            code => name(&EDGE_KINDS, code)?,
        };
        let mut reference = json!({
            "fromNodeId": endpoint(out, row.from_idx, row.from_id_str)?,
            "referenceName": required(out, row.reference_name)?, "referenceKind": kind,
            "line": row.line, "column": row.column,
        });
        if *with_file {
            reference["filePath"] = file.into();
        }
        list(out, row.candidates, &mut reference, "candidates");
        refs.push(reference);
    }
    let mut result = json!({"durationMs": 0, "errors": []});
    result["nodes"] = nodes.into();
    result["edges"] = edges.into();
    result["unresolvedReferences"] = refs.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (EmitOut, RefRow) {
        let mut out = EmitOut {
            tables: Tables::default(),
            arena: Arena::default(),
        };
        let row = RefRow {
            from_idx: NONE,
            kind: FUNCTION_REF_CODE,
            line: 7,
            column: 0,
            reference_name: out.arena.put("call"),
            candidates: out.arena.put_list(&["A".into(), "B".into()]),
            from_id_str: out.arena.put("id"),
        };
        (out, row)
    }

    #[test]
    fn a_reference_with_file_and_candidates() {
        let (mut out, row) = fixture();
        out.tables.push_ref_with_file(&row);
        assert_eq!(
            decode("a.rb", "ruby", &out).unwrap(),
            json!({
                "nodes": [], "edges": [], "durationMs": 0, "errors": [],
                "unresolvedReferences": [{
                    "fromNodeId": "id", "referenceName": "call", "referenceKind": "function_ref",
                    "line": 7, "column": 0, "filePath": "a.rb", "candidates": ["A", "B"]
                }]
            })
        );
    }

    #[test]
    fn rejects_rows_without_an_end_or_a_name() {
        let (_, row) = fixture();
        for wrong in [
            RefRow { from_idx: 0, ..row },
            RefRow {
                from_id_str: NONE_STR,
                ..row
            },
            RefRow {
                reference_name: NONE_STR,
                ..row
            },
            RefRow { kind: 99, ..row },
        ] {
            let (mut out, _) = fixture();
            out.tables.push_ref(&wrong);
            assert!(decode("", "", &out).is_err());
        }
    }
}
