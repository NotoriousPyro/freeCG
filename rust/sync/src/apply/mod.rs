// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::{hash, Manifest, Patch, Snapshot, MAX_BYTES, VERSION};
use freecg_contracts::{Error, Result};
use freecg_sqlite::layout;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path};

fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn validate(snapshot: &Snapshot) -> Result<()> {
    let mut owners = HashMap::new();
    for (path, file) in &snapshot.files {
        if !valid_path(path)
            || file.content_hash.is_empty()
            || file
                .scip_doc_hash
                .as_ref()
                .is_some_and(|h| h.len() != 64 || !h.bytes().all(|c| c.is_ascii_hexdigit()))
            || file.language.is_empty()
            || file.size > i64::MAX as u64
        {
            return Err(Error::Corrupt);
        }
        for node in &file.nodes {
            if node.file != *path
                || node.id.is_empty()
                || node.kind.is_empty()
                || owners.insert(&node.id, path).is_some()
            {
                return Err(Error::Corrupt);
            }
            let attrs: Value =
                serde_json::from_str(&node.attributes).map_err(|_| Error::Corrupt)?;
            if !attrs["qualified_name"].is_string()
                || !attrs["language"].is_string()
                || !["end_line", "end_column"]
                    .iter()
                    .all(|&key| attrs[key].as_u64().is_some_and(|n| n <= u32::MAX as u64))
            {
                return Err(Error::Corrupt);
            }
        }
    }
    // Edges belong to the source file, but can target any file in the final view.
    for (path, file) in &snapshot.files {
        for edge in &file.edges {
            if edge.kind.is_empty()
                || owners.get(&edge.source) != Some(&path)
                || !owners.contains_key(&edge.target)
            {
                return Err(Error::Corrupt);
            }
        }
    }
    Ok(())
}

pub fn reconstruct(
    repository: &str,
    base: Option<&Snapshot>,
    manifest: &Manifest,
    bytes: &[u8],
) -> Result<Snapshot> {
    if manifest.version != VERSION || manifest.bytes > MAX_BYTES {
        return Err(Error::Unsupported);
    }
    if repository.trim().is_empty() || manifest.repository != repository {
        return Err(Error::WrongView);
    }
    if bytes.len() != manifest.bytes || hash(bytes) != manifest.checksum {
        return Err(Error::Corrupt);
    }
    let mut files = match &manifest.base {
        Some(expected) => {
            let base = base.ok_or(Error::WrongView)?;
            if base.repository != repository || base.stamp()? != *expected {
                return Err(Error::WrongView);
            }
            base.files.clone()
        }
        None => Default::default(),
    };
    let patch: Patch = serde_json::from_slice(bytes).map_err(|_| Error::Corrupt)?;
    // v1 uses the exporter's deterministic encoding. In particular, don't let
    // a repeated changed-file key disappear during BTreeMap deserialization.
    if serde_json::to_vec(&patch).map_err(|_| Error::Corrupt)? != bytes {
        return Err(Error::Corrupt);
    }
    for path in patch.removed {
        // Removing twice, removing from a full image, and unknown paths all fail.
        if !valid_path(&path) || patch.changed.contains_key(&path) || files.remove(&path).is_none()
        {
            return Err(Error::Corrupt);
        }
    }
    files.extend(patch.changed);
    let snapshot = Snapshot {
        repository: repository.to_owned(),
        generation: manifest.target.generation,
        files,
    };
    if snapshot.stamp()? != manifest.target {
        return Err(Error::Corrupt);
    }
    validate(&snapshot)?;
    Ok(snapshot)
}

fn storage(error: impl std::fmt::Display) -> Error {
    Error::Storage(error.to_string())
}

/// The caller owns the private staging directory and discards failed stages.
pub fn materialize(snapshot: &Snapshot, path: &Path) -> Result<()> {
    validate(snapshot)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        match fs::symlink_metadata(sidecar) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(storage(e)),
            Ok(_) => return Err(Error::Conflict),
        }
    }
    fs::File::create_new(path).map_err(storage)?;
    let mut db =
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(storage)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE")
        .map_err(storage)?;
    let tx = db.transaction().map_err(storage)?;
    layout::create(&tx).map_err(storage)?;
    insert_graph(&tx, snapshot).map_err(storage)?;
    tx.commit().map_err(storage)?;
    let status: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(storage)?;
    if status != "ok" {
        return Err(Error::Corrupt);
    }
    db.close().map_err(|(_, e)| storage(e))
}

fn insert_graph(db: &Connection, snapshot: &Snapshot) -> rusqlite::Result<()> {
    let mut files = db.prepare(
        "INSERT INTO files(path,content_hash,language,size,modified_at,indexed_at,node_count,scip_doc_hash)
         VALUES(?,?,?,?,0,0,?,?)",
    )?;
    let mut nodes = db.prepare(
        "INSERT INTO nodes(id,kind,name,file_path,start_line,start_column,
         qualified_name,language,end_line,end_column,docstring,signature,visibility,is_exported,
         is_async,is_static,is_abstract,decorators,type_parameters,return_type,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,
         ?7->>'qualified_name',?7->>'language',?7->>'end_line',?7->>'end_column',
         ?7->>'docstring',?7->>'signature',?7->>'visibility',?7->>'is_exported',
         ?7->>'is_async',?7->>'is_static',?7->>'is_abstract',?7->>'decorators',
         ?7->>'type_parameters',?7->>'return_type',0)",
    )?;
    let mut rowids = HashMap::new();
    for (path, file) in &snapshot.files {
        files.execute(params![
            path,
            file.content_hash,
            file.language,
            file.size,
            file.nodes.len(),
            file.scip_doc_hash
        ])?;
        for n in &file.nodes {
            let rowid = nodes.insert(params![
                n.id,
                n.kind,
                n.name,
                n.file,
                n.line,
                n.column,
                n.attributes
            ])?;
            rowids.insert(n.id.as_str(), rowid);
        }
    }
    // Synced snapshots are read-only. Preserve parallel sites from the
    // graph contract instead of applying the local indexer's deduplication.
    let mut links = layout::Links::new(db)?;
    for file in snapshot.files.values() {
        for e in &file.edges {
            let rowid = |id: &str| rowids.get(id).copied();
            links.add(&layout::Link {
                source: rowid(&e.source).ok_or(rusqlite::Error::QueryReturnedNoRows)?,
                target: rowid(&e.target).ok_or(rusqlite::Error::QueryReturnedNoRows)?,
                kind: &e.kind,
                line: e.line,
                column: e.column,
                metadata: e.metadata.as_deref(),
                provenance: e.provenance.as_deref(),
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{export::Export, FileGraph};
    use freecg_contracts::{Edge, Node};

    fn snapshot(path: &str, generation: u64) -> Snapshot {
        let node = Node {
            id: "f".into(),
            kind: "function".into(),
            name: "f".into(),
            file: path.into(),
            line: 1,
            column: 0,
            attributes: r#"{"qualified_name":"f","language":"rust","end_line":1,"end_column":8}"#
                .into(),
        };
        let edge = Edge {
            source: "f".into(),
            target: "f".into(),
            kind: "calls".into(),
            line: Some(1),
            column: None,
            metadata: None,
            provenance: None,
        };
        let file = FileGraph {
            content_hash: hash(b"fn f(){}"),
            scip_doc_hash: None,
            language: "rust".into(),
            size: 8,
            nodes: vec![node],
            edges: vec![edge; 2],
        };
        Snapshot {
            repository: "repo".into(),
            generation,
            files: [(path.to_owned(), file)].into(),
        }
    }

    #[test]
    fn delta_requires_exact_base_but_full_replaces_any_base() {
        let base = snapshot("old.rs", 1);
        let wrong = snapshot("other.rs", 1);
        let target = snapshot("new.rs", 2);
        let delta = Export::build(&target, Some(&base)).unwrap();
        let apply = |base| reconstruct("repo", base, &delta.manifest, &delta.bytes);
        assert_eq!(apply(None), Err(Error::WrongView));
        assert_eq!(apply(Some(&wrong)), Err(Error::WrongView));
        assert_eq!(apply(Some(&base)).unwrap(), target);
        let full = Export::build(&target, None).unwrap();
        assert_eq!(
            reconstruct("repo", Some(&wrong), &full.manifest, &full.bytes).unwrap(),
            target
        );
    }

    #[test]
    fn verifies_payload_and_result_independently() {
        let mut full = Export::build(&snapshot("src/lib.rs", 1), None).unwrap();
        full.bytes[0] ^= 1;
        assert_eq!(
            reconstruct("repo", None, &full.manifest, &full.bytes),
            Err(Error::Corrupt)
        );
        full.bytes[0] ^= 1;
        full.manifest.target.digest.clear();
        assert_eq!(
            reconstruct("repo", None, &full.manifest, &full.bytes),
            Err(Error::Corrupt)
        );
    }

    #[test]
    fn matching_digest_cannot_hide_invalid_graph() {
        let mut dangling = snapshot("lib.rs", 1);
        dangling.files.get_mut("lib.rs").unwrap().edges[0].target = "missing".into();
        for target in [dangling, snapshot("../lib.rs", 1)] {
            let full = Export::build(&target, None).unwrap();
            assert_eq!(
                reconstruct("repo", None, &full.manifest, &full.bytes),
                Err(Error::Corrupt)
            );
        }
    }

    #[test]
    fn sqlite_preserves_parallel_edges() {
        let db = Connection::open_in_memory().unwrap();
        layout::create(&db).unwrap();
        insert_graph(&db, &snapshot("lib.rs", 1)).unwrap();
        let count: i64 = db
            .query_row("SELECT count(*) FROM edges", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }
}
