// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use base64::prelude::*;
use freecg_contracts::{Direction, Error, Reader, Result};
use freecg_server::store::TeamReader;
use freecg_sync::{export::Export, FileGraph, Snapshot, Stamp, MAX_BYTES};
use serde_json::json;
use std::sync::{atomic::AtomicBool, Mutex};

// Keep only one visible graph and one encoded response. Eviction or a
// server restart may turn the next delta request into a full refresh.
struct Session {
    graph: Snapshot,
    transfer: Export,
}
static CACHE: Mutex<Option<Session>> = Mutex::new(None);

fn snapshot(reader: &TeamReader) -> Result<Snapshot> {
    let mut graph = Snapshot {
        repository: reader.view().repository.clone(),
        generation: reader.view().generation,
        files: Default::default(),
    };
    for freecg_postgres::GraphFile {
        path,
        content_hash,
        language,
        size,
        scip_doc_hash,
    } in reader.graph_files()?
    {
        graph.files.insert(
            path,
            FileGraph {
                content_hash,
                scip_doc_hash,
                language,
                size,
                nodes: vec![],
                edges: vec![],
            },
        );
    }
    let cancel = AtomicBool::new(false);
    let mut remaining = MAX_BYTES;
    for ids in reader.ids(&cancel)?.chunks(256) {
        let nodes = reader.nodes(ids, &cancel)?;
        let edges = reader.bounded_edges(ids, Direction::Outgoing, &cancel, 100_000)?;
        for (node, edges) in nodes.into_iter().zip(edges) {
            let node = node.ok_or(Error::Corrupt)?;
            remaining = remaining
                .checked_sub(
                    serde_json::to_vec(&(&node, &edges))
                        .map_err(|_| Error::Corrupt)?
                        .len(),
                )
                .ok_or(Error::Unsupported)?;
            let file = graph.files.get_mut(&node.file).ok_or(Error::Corrupt)?;
            file.nodes.push(node);
            file.edges.extend(edges);
        }
    }
    graph.stamp()?;
    Ok(graph)
}
pub fn response(
    reader: TeamReader,
    base: Option<&Stamp>,
    index: Option<usize>,
    checksum: Option<&str>,
) -> Result<String> {
    let mut slot = CACHE.lock().map_err(|_| Error::Conflict)?;
    let view = reader.view();
    let same = slot.as_ref().is_some_and(|s| {
        s.graph.repository == view.repository && s.graph.generation == view.generation
    });
    if let Some(i) = index {
        let s = slot
            .as_ref()
            .filter(|s| {
                same && s.transfer.manifest.base.as_ref() == base
                    && checksum == Some(&s.transfer.manifest.checksum)
            })
            .ok_or(Error::WrongView)?;
        let data = s.transfer.chunk(i)?;
        return Ok(
            json!({"index":i,"data":BASE64_STANDARD.encode(data),"hash":freecg_sync::hash(data)})
                .to_string(),
        );
    }
    if checksum.is_some() {
        return Err(Error::Corrupt);
    }
    if same {
        let s = slot.as_mut().ok_or(Error::Conflict)?;
        if s.transfer.manifest.base.as_ref() != base && s.transfer.manifest.base.is_some() {
            s.transfer = Export::build(&s.graph, None)?;
        }
    } else {
        let graph = snapshot(&reader)?;
        let old = slot.as_ref().filter(|s| {
            s.graph.repository == view.repository && Some(&s.transfer.manifest.target) == base
        });
        let transfer = Export::build(&graph, old.map(|s| &s.graph))?;
        *slot = Some(Session { graph, transfer });
    }
    serde_json::to_string(&slot.as_ref().ok_or(Error::Conflict)?.transfer.manifest)
        .map_err(|_| Error::Corrupt)
}
