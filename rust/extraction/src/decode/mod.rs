// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Decode ABI v2 as defined in codegraph-kernel/src/buffers.rs and layout.ts.

use codegraph_kernel::EmitOut;
use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const NONE: u32 = u32::MAX;
const FUNCTION_REF: u8 = 200;
const FILE_PATH: u8 = 1;

fn rows<'a, const N: usize>(
    bytes: &'a [u8],
    count: u32,
    table: &str,
) -> Result<&'a [[u8; N]], String> {
    let (rows, remainder) = bytes.as_chunks::<N>();
    if !remainder.is_empty() || rows.len() != count as usize {
        return Err(format!(
            "invalid {table} length {} for {count} rows",
            bytes.len()
        ));
    }
    Ok(rows)
}

// Offsets are fixed by the ABI. Only validated, fixed-width rows reach here.
fn word(row: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]])
}

struct Arena<'a>(&'a [u8]);

impl<'a> Arena<'a> {
    fn text(&self, row: &[u8], at: usize) -> Result<Option<&'a str>, String> {
        let offset = word(row, at);
        if offset == NONE {
            return Ok(None);
        }
        let len = word(row, at + 4) as usize;
        let bytes = self
            .0
            .get(offset as usize..)
            .and_then(|tail| tail.get(..len))
            .ok_or_else(|| format!("invalid arena range at {offset} of length {len}"))?;
        std::str::from_utf8(bytes)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    fn required(&self, row: &[u8], at: usize) -> Result<&'a str, String> {
        self.text(row, at)?
            .ok_or_else(|| format!("missing string at row offset {at}"))
    }

    fn endpoint(
        &self,
        ids: &[&'a str],
        index: u32,
        row: &[u8],
        at: usize,
    ) -> Result<&'a str, String> {
        if index == NONE {
            return self.required(row, at);
        }
        ids.get(index as usize)
            .copied()
            .ok_or_else(|| format!("invalid node index {index}"))
    }

    fn list(&self, row: &[u8], at: usize, out: &mut Value, key: &str) -> Result<(), String> {
        if let Some(text) = self.text(row, at)? {
            out[key] = Value::Array(text.split('\0').map(Value::from).collect());
        }
        Ok(())
    }
}

fn kind(names: &[String], code: u8) -> Result<&str, String> {
    names
        .get(code as usize)
        .map(String::as_str)
        .ok_or_else(|| format!("invalid kind {code}"))
}

pub fn decode(file: &str, language: &str, raw: &EmitOut) -> Result<Value, String> {
    let meta = raw.meta.get(..36).ok_or("kernel meta too short")?;
    if meta[0] != 2 {
        return Err(format!("kernel buffer ABI {} != expected 2", meta[0]));
    }
    let node_rows = rows::<96>(&raw.nodes, word(meta, 4), "nodes")?;
    let edge_rows = rows::<44>(&raw.edges, word(meta, 8), "edges")?;
    let ref_rows = rows::<40>(&raw.refs, word(meta, 12), "refs")?;
    if word(meta, 16) as usize != raw.arena.len() {
        return Err("kernel arena length mismatch".into());
    }
    let arena = Arena(&raw.arena);
    let contract = codegraph_kernel::contract_info();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let mut nodes = Vec::with_capacity(node_rows.len());
    let mut ids = Vec::with_capacity(node_rows.len());
    for row in node_rows {
        let id = arena.required(row, 36)?;
        ids.push(id);
        let mut node = json!({
            "id": id, "kind": kind(&contract.node_kinds, row[0])?,
            "name": arena.required(row, 20)?, "qualifiedName": arena.required(row, 28)?,
            "filePath": file, "language": language, "updatedAt": now,
            "startLine": word(row, 4), "endLine": word(row, 8),
            "startColumn": word(row, 12), "endColumn": word(row, 16),
        });
        for (at, key) in [(44, "docstring"), (52, "signature"), (76, "returnType")] {
            if let Some(text) = arena.text(row, at)? {
                node[key] = text.into();
            }
        }
        if let Some(&name) = ["", "public", "private", "protected", "internal"].get(row[1] as usize)
        {
            if row[1] != 0 {
                node["visibility"] = name.into();
            }
        }
        let flags = u16::from_le_bytes([row[2], row[3]]);
        for (pair, key) in ["isExported", "isAsync", "isStatic", "isAbstract"]
            .iter()
            .enumerate()
        {
            let bits = flags >> (2 * pair);
            if bits & 1 != 0 {
                node[*key] = (bits & 2 != 0).into();
            }
        }
        arena.list(row, 60, &mut node, "decorators")?;
        arena.list(row, 68, &mut node, "typeParameters")?;
        if let Some(extra) = arena.text(row, 84)? {
            let props: Map<String, Value> =
                serde_json::from_str(extra).map_err(|e| e.to_string())?;
            for (key, value) in props {
                node[key] = value;
            }
        }
        nodes.push(node);
    }

    let mut edges = Vec::with_capacity(edge_rows.len());
    for row in edge_rows {
        let mut edge = json!({
            "source": arena.endpoint(&ids, word(row, 0), row, 28)?,
            "target": arena.endpoint(&ids, word(row, 4), row, 36)?,
            "kind": kind(&contract.edge_kinds, row[8])?,
        });
        for (at, key) in [(12, "line"), (16, "column")] {
            let value = word(row, at);
            if value != NONE {
                edge[key] = value.into();
            }
        }
        if let Some(&name) = ["", "tree-sitter", "scip", "heuristic"].get(row[9] as usize) {
            if row[9] != 0 {
                edge["provenance"] = name.into();
            }
        }
        if let Some(metadata) = arena.text(row, 20)? {
            edge["metadata"] = serde_json::from_str(metadata).map_err(|e| e.to_string())?;
        }
        edges.push(edge);
    }

    let mut refs = Vec::with_capacity(ref_rows.len());
    for row in ref_rows {
        let reference_kind = match row[4] {
            FUNCTION_REF => "function_ref",
            code => kind(&contract.edge_kinds, code)?,
        };
        let mut reference = json!({
            "fromNodeId": arena.endpoint(&ids, word(row, 0), row, 32)?,
            "referenceName": arena.required(row, 16)?, "referenceKind": reference_kind,
            "line": word(row, 8), "column": word(row, 12),
        });
        if row[5] & FILE_PATH != 0 {
            reference["filePath"] = file.into();
        }
        arena.list(row, 24, &mut reference, "candidates")?;
        refs.push(reference);
    }
    let errors: Vec<Value> = match arena.text(meta, 20)? {
        Some(text) => serde_json::from_str(text).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let mut result = json!({"durationMs": 0});
    result["nodes"] = nodes.into();
    result["edges"] = edges.into();
    result["unresolvedReferences"] = refs.into();
    result["errors"] = errors.into();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(row: &mut [u8], at: usize, value: u32) {
        row[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture() -> EmitOut {
        let arena = b"idcallA\0B[{\"line\":3}]".to_vec();
        let mut meta = vec![0; 36];
        meta[0] = 2;
        put(&mut meta, 12, 1);
        put(&mut meta, 16, arena.len() as u32);
        put(&mut meta, 20, 9);
        put(&mut meta, 24, arena.len() as u32 - 9);
        let mut refs = vec![0; 40];
        put(&mut refs, 0, NONE);
        refs[4] = FUNCTION_REF;
        refs[5] = FILE_PATH;
        put(&mut refs, 8, 7);
        put(&mut refs, 16, 2);
        put(&mut refs, 20, 4);
        put(&mut refs, 24, 6);
        put(&mut refs, 28, 3);
        put(&mut refs, 36, 2);
        EmitOut {
            meta,
            nodes: vec![],
            edges: vec![],
            refs,
            arena,
        }
    }

    #[test]
    fn reference_and_parse_errors() {
        let result = decode("a.rb", "ruby", &fixture()).unwrap();
        assert_eq!(
            result,
            json!({
                "nodes": [], "edges": [], "durationMs": 0, "errors": [{"line": 3}],
                "unresolvedReferences": [{
                    "fromNodeId": "id", "referenceName": "call", "referenceKind": "function_ref",
                    "line": 7, "column": 0, "filePath": "a.rb", "candidates": ["A", "B"]
                }]
            })
        );
    }

    #[test]
    fn rejects_truncated_tables_and_impossible_counts() {
        let mut raw = fixture();
        put(&mut raw.meta, 4, u32::MAX);
        assert!(decode("", "", &raw).is_err());
        put(&mut raw.meta, 4, 0);
        raw.refs.pop();
        assert!(decode("", "", &raw).is_err());
        raw.meta.truncate(35);
        assert!(decode("", "", &raw).is_err());
    }

    #[test]
    fn rejects_invalid_endpoints_and_arena_ranges() {
        for (at, value) in [(0, 0), (16, NONE - 1), (20, u32::MAX), (32, NONE)] {
            let mut raw = fixture();
            put(&mut raw.refs, at, value);
            assert!(decode("", "", &raw).is_err());
        }
        let mut raw = fixture();
        put(&mut raw.meta, 24, u32::MAX);
        assert!(decode("", "", &raw).is_err());
    }
}
