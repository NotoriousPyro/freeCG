// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Experimental immutable CSR. The caller supplies the complete ID inventory,
//! including isolated nodes. Reader cannot detect omitted disconnected components.
use freecg_contracts::{Direction, Edge, Error, Id, Node, Reader, Result, View};
mod layer;
pub use layer::{Layer, Usage};

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const MAGIC: &[u8; 8] = b"FCGCSR01";
type NodeRecord = (Id, String, String, String, u32, u32, String);
type Site = (
    usize,
    String,
    Option<u32>,
    Option<u32>,
    Option<String>,
    Option<String>,
);
type Snapshot = (u32, String, u64, Vec<NodeRecord>, Vec<usize>, Vec<Site>);

pub struct Csr {
    view: View,
    ids: HashMap<Id, usize>,
    nodes: Vec<Node>,
    offsets: Vec<usize>,
    sites: Vec<Site>,
    incoming: Vec<usize>,
    // Each incoming entry points to the source row and the shared site.
    reverse: Vec<(usize, usize)>,
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

fn storage(e: std::io::Error) -> Error {
    Error::Storage(e.to_string())
}

// FNV-1a detects accidental damage. Snapshots are local caches, not authenticated input.
fn checksum(bytes: &[u8]) -> [u8; 8] {
    bytes
        .iter()
        .fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        })
        .to_le_bytes()
}

impl Csr {
    pub fn build(source: &dyn Reader, ids: &[Id], cancel: &AtomicBool) -> Result<Self> {
        check(cancel)?;
        let view = source.view().clone();
        let mut keys = ids.to_vec();
        keys.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        keys.dedup();
        let index: HashMap<_, _> = keys
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, k)| (k, i))
            .collect();
        let mut nodes = Vec::with_capacity(keys.len());
        let mut offsets = vec![0];
        let mut sites = Vec::new();
        for batch in keys.chunks(512) {
            check(cancel)?;
            let records = source.nodes(batch, cancel)?;
            let rows = source.edges(batch, Direction::Outgoing, cancel)?;
            if records.len() != batch.len() || rows.len() != batch.len() {
                return Err(Error::Corrupt);
            }
            for ((key, node), mut row) in batch.iter().zip(records).zip(rows) {
                check(cancel)?;
                nodes.push(node.filter(|n| &n.id == key).ok_or(Error::Corrupt)?);
                Direction::Outgoing.sort(&mut row);
                for e in row {
                    check(cancel)?;
                    if &e.source != key {
                        return Err(Error::Corrupt);
                    }
                    let target = *index.get(&e.target).ok_or(Error::Corrupt)?;
                    sites.push((target, e.kind, e.line, e.column, e.metadata, e.provenance));
                }
                offsets.push(sites.len());
            }
        }
        if source.view() != &view {
            return Err(Error::WrongView);
        }
        Self::assemble(view, index, nodes, offsets, sites, cancel)
    }

    fn assemble(
        view: View,
        ids: HashMap<Id, usize>,
        nodes: Vec<Node>,
        offsets: Vec<usize>,
        sites: Vec<Site>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        check(cancel)?;
        let n = nodes.len();
        if ids.len() != n
            || offsets.len() != n + 1
            || offsets.first() != Some(&0)
            || offsets.last() != Some(&sites.len())
            || !offsets.is_sorted()
            || !nodes
                .windows(2)
                .all(|w| w[0].id.encode_utf16().lt(w[1].id.encode_utf16()))
        {
            return Err(Error::Corrupt);
        }
        let mut incoming = vec![0; n + 1];
        for node in &nodes {
            check(cancel)?;
            if node.line == 0
                || !matches!(
                    serde_json::from_str::<serde_json::Value>(&node.attributes),
                    Ok(serde_json::Value::Object(_))
                )
            {
                return Err(Error::Corrupt);
            }
        }
        for site in &sites {
            check(cancel)?;
            if site.0 >= n || site.2 == Some(0) {
                return Err(Error::Corrupt);
            }
            incoming[site.0 + 1] += 1;
        }
        for i in 0..n {
            incoming[i + 1] += incoming[i]
        }
        let mut cursor = incoming.clone();
        let mut reverse = vec![(0, 0); sites.len()];
        for (source, bounds) in offsets.windows(2).enumerate() {
            check(cancel)?;
            let row = &sites[bounds[0]..bounds[1]];
            if !row.is_sorted_by(|a, b| {
                a.1.encode_utf16()
                    .cmp(b.1.encode_utf16())
                    .then_with(|| (a.0, a.2, a.3, &a.4, &a.5).cmp(&(b.0, b.2, b.3, &b.4, &b.5)))
                    .is_le()
            }) {
                return Err(Error::Corrupt);
            }
            for i in bounds[0]..bounds[1] {
                let next = &mut cursor[sites[i].0];
                reverse[*next] = (source, i);
                *next += 1;
            }
        }
        // Source rows were visited in UTF-16 order. A stable kind sort retains
        // that order and the existing tie-breaks for parallel sites.
        for bounds in incoming.windows(2) {
            check(cancel)?;
            reverse[bounds[0]..bounds[1]]
                .sort_by(|a, b| sites[a.1].1.encode_utf16().cmp(sites[b.1].1.encode_utf16()));
        }
        check(cancel)?;
        Ok(Self {
            view,
            ids,
            nodes,
            offsets,
            sites,
            incoming,
            reverse,
        })
    }

    /// Write to a caller-owned staging path. Publication is a separate operation.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        fs::write(path, self.encode()?).map_err(storage)
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let records: Vec<_> = self
            .nodes
            .iter()
            .map(|n| {
                (
                    &n.id,
                    &n.kind,
                    &n.name,
                    &n.file,
                    n.line,
                    n.column,
                    &n.attributes,
                )
            })
            .collect();
        let mut bytes = MAGIC.to_vec();
        serde_json::to_writer(
            &mut bytes,
            &(
                freecg_contracts::VERSION,
                &self.view.repository,
                self.view.generation,
                records,
                &self.offsets,
                &self.sites,
            ),
        )
        .map_err(|_| Error::Corrupt)?;
        let digest = checksum(&bytes);
        bytes.extend_from_slice(&digest);
        Ok(bytes)
    }

    pub fn load(path: impl AsRef<Path>, expected: &View) -> Result<Self> {
        Self::decode(&fs::read(path).map_err(storage)?, expected)
    }

    fn decode(bytes: &[u8], expected: &View) -> Result<Self> {
        if bytes.len() < 16 {
            return Err(Error::Corrupt);
        }
        let (body, digest) = bytes.split_at(bytes.len() - 8);
        if checksum(body) != digest {
            return Err(Error::Corrupt);
        }
        let payload = body.strip_prefix(MAGIC).ok_or(Error::Unsupported)?;
        let (version, repository, generation, records, offsets, sites): Snapshot =
            serde_json::from_slice(payload).map_err(|_| Error::Corrupt)?;
        if version != freecg_contracts::VERSION {
            return Err(Error::Unsupported);
        }
        let view = View {
            repository,
            generation,
        };
        if &view != expected {
            return Err(Error::WrongView);
        }
        let nodes: Vec<_> = records
            .into_iter()
            .map(|(id, kind, name, file, line, column, attributes)| Node {
                id,
                kind,
                name,
                file,
                line,
                column,
                attributes,
            })
            .collect();
        let ids = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        Self::assemble(view, ids, nodes, offsets, sites, &AtomicBool::new(false))
    }

    fn edge(&self, source: usize, i: usize, cancel: &AtomicBool) -> Result<Edge> {
        check(cancel)?;
        let (target, kind, line, column, metadata, provenance) = &self.sites[i];
        Ok(Edge {
            source: self.nodes[source].id.clone(),
            target: self.nodes[*target].id.clone(),
            kind: kind.clone(),
            line: *line,
            column: *column,
            metadata: metadata.clone(),
            provenance: provenance.clone(),
        })
    }
}

impl Reader for Csr {
    fn view(&self) -> &View {
        &self.view
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        check(cancel)?;
        ids.iter()
            .map(|id| {
                check(cancel)?;
                Ok(self.ids.get(id).map(|&i| self.nodes[i].clone()))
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
        ids.iter()
            .map(|id| {
                check(cancel)?;
                let Some(&i) = self.ids.get(id) else {
                    return Ok(Vec::new());
                };
                match direction {
                    Direction::Outgoing => (self.offsets[i]..self.offsets[i + 1])
                        .map(|j| self.edge(i, j, cancel))
                        .collect(),
                    Direction::Incoming => self.reverse[self.incoming[i]..self.incoming[i + 1]]
                        .iter()
                        .map(|&(src, j)| self.edge(src, j, cancel))
                        .collect(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;
    static RUN: AtomicBool = AtomicBool::new(false);

    struct Scan(View, Vec<Edge>);
    impl Reader for Scan {
        fn view(&self) -> &View {
            &self.0
        }
        fn nodes(&self, ids: &[Id], _: &AtomicBool) -> Result<Vec<Option<Node>>> {
            Ok(ids
                .iter()
                .map(|id| {
                    Some(Node {
                        id: id.clone(),
                        kind: "fn".into(),
                        name: id.clone(),
                        file: "x".into(),
                        line: 1,
                        column: 0,
                        attributes: "{\"a\":1}".into(),
                    })
                })
                .collect())
        }
        fn edges(&self, ids: &[Id], dir: Direction, _: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
            Ok(ids
                .iter()
                .map(|id| {
                    let mut row: Vec<_> = self
                        .1
                        .iter()
                        .filter(|e| dir.endpoints(e).0 == id.as_str())
                        .cloned()
                        .collect();
                    dir.sort(&mut row);
                    row
                })
                .collect())
        }
    }
    fn view() -> View {
        View {
            repository: "repo".into(),
            generation: 7,
        }
    }
    fn edge(a: &str, b: &str) -> Edge {
        Edge {
            source: a.into(),
            target: b.into(),
            kind: "calls".into(),
            line: Some(3),
            column: Some(0),
            metadata: Some("{\"k\":2}".into()),
            provenance: Some("local".into()),
        }
    }
    #[test]
    fn layer_uses_the_snapshot_and_falls_back() {
        let dir = std::env::temp_dir().join(format!("freecg-layer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("g.bin");
        let ids = || vec!["a".to_string(), "b".into()];
        let scan = Arc::new(Scan(view(), vec![edge("a", "b")]));
        let read = |layer: &Layer<Scan>| {
            for d in [Direction::Incoming, Direction::Outgoing] {
                assert_eq!(
                    layer.edges(&ids(), d, &RUN).unwrap(),
                    scan.edges(&ids(), d, &RUN).unwrap()
                );
            }
            let u = layer.usage();
            (u.state, u.fast, u.direct)
        };
        let start = |ids| Layer::start(scan.clone(), Some(path.clone()), move |_, _| ids, true);
        assert_eq!(read(&start(Ok(ids()))), ("built", 2, 0));
        // A saved snapshot needs no ID list.
        assert_eq!(read(&start(Err(Error::Corrupt))), ("loaded", 2, 0));
        fs::write(&path, b"damaged").unwrap();
        assert_eq!(read(&start(Err(Error::Corrupt))), ("failed", 0, 2));
        assert_eq!(read(&start(Ok(ids()))), ("built", 2, 0));
        assert_eq!(read(&start(Err(Error::Corrupt))), ("loaded", 2, 0));

        // Reads never wait for a build on another thread.
        let (go, gate) = std::sync::mpsc::channel::<()>();
        fs::remove_file(&path).unwrap();
        let layer = Layer::start(
            scan.clone(),
            Some(path.clone()),
            move |_, _| {
                gate.recv().unwrap();
                Ok(vec!["a".into(), "b".into()])
            },
            false,
        );
        assert_eq!(read(&layer), ("building", 0, 2));
        go.send(()).unwrap();
        while layer.usage().state == "building" {
            std::thread::yield_now();
        }
        assert_eq!(read(&layer), ("built", 2, 2));
        while Arc::strong_count(&layer) > 1 {
            std::thread::yield_now();
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hub_and_parallel_sites_round_trip() {
        let mut ids: Vec<_> = (0..1200).map(|i| i.to_string()).collect();
        ids.extend(["\u{e000}", "\u{10000}", "hub"].map(String::from));
        let mut edges: Vec<_> = ids
            .iter()
            .flat_map(|id| [edge(id, "hub"), edge("hub", id)])
            .collect();
        edges.push(edge("hub", "0"));
        edges.push(Edge {
            line: None,
            ..edge("hub", "0")
        });
        edges.push(Edge {
            kind: "alias".into(),
            ..edge("0", "hub")
        });
        ids.extend(["alone", "hub"].map(String::from));
        let scan = Scan(view(), edges);
        let csr = Csr::build(&scan, &ids, &RUN).unwrap();
        let loaded = Csr::decode(&csr.encode().unwrap(), &view()).unwrap();
        let query = [
            "hub".into(),
            "absent".into(),
            "alone".into(),
            "0".into(),
            "hub".into(),
        ];
        for graph in [&csr, &loaded] {
            let nodes = graph.nodes(&query, &RUN).unwrap();
            assert!(nodes[1].is_none());
            assert_eq!(nodes[2], scan.nodes(&query, &RUN).unwrap()[2]);
            for dir in [Direction::Incoming, Direction::Outgoing] {
                assert_eq!(
                    graph.edges(&query, dir, &RUN),
                    scan.edges(&query, dir, &RUN)
                );
            }
        }
    }
    #[test]
    fn empty_cancelled_and_incomplete() {
        let scan = Scan(view(), vec![]);
        let csr = Csr::build(&scan, &[], &RUN).unwrap();
        let loaded = Csr::decode(&csr.encode().unwrap(), &view()).unwrap();
        assert_eq!(loaded.nodes(&["missing".into()], &RUN).unwrap(), vec![None]);
        let stop = AtomicBool::new(true);
        assert!(matches!(
            Csr::build(&scan, &[], &stop),
            Err(Error::Cancelled)
        ));
        assert_eq!(
            loaded.edges(&[], Direction::Incoming, &stop),
            Err(Error::Cancelled)
        );
        assert_eq!(loaded.nodes(&[], &stop), Err(Error::Cancelled));
        assert!(matches!(
            Csr::build(&Scan(view(), vec![edge("a", "b")]), &["a".into()], &RUN),
            Err(Error::Corrupt)
        ));
    }
    #[test]
    fn truncated_corrupted_and_wrong_view() {
        let mut bytes = Csr::build(&Scan(view(), vec![]), &[], &RUN)
            .unwrap()
            .encode()
            .unwrap();
        for end in 0..bytes.len() {
            assert!(Csr::decode(&bytes[..end], &view()).is_err())
        }
        for other in [
            View {
                generation: 8,
                ..view()
            },
            View {
                repository: "other".into(),
                ..view()
            },
        ] {
            assert!(matches!(Csr::decode(&bytes, &other), Err(Error::WrongView)));
        }
        bytes[9] ^= 1;
        assert!(matches!(Csr::decode(&bytes, &view()), Err(Error::Corrupt)));
    }
    #[test]
    fn malformed_with_valid_checksum() {
        let csr = Csr::build(
            &Scan(view(), vec![edge("a", "b")]),
            &["a".into(), "b".into()],
            &RUN,
        )
        .unwrap();
        let bytes = csr.encode().unwrap();
        let original: serde_json::Value =
            serde_json::from_slice(&bytes[8..bytes.len() - 8]).unwrap();
        for (path, value, error) in [
            ("/0", json!(99), Error::Unsupported),
            ("/3/1/0", json!("a"), Error::Corrupt),
            ("/3/0/6", json!("[]"), Error::Corrupt),
            ("/4", json!([0, 2, 1]), Error::Corrupt),
            ("/4", json!([0, 1]), Error::Corrupt),
            ("/5/0/0", json!(usize::MAX), Error::Corrupt),
        ] {
            let mut changed = original.clone();
            *changed.pointer_mut(path).unwrap() = value;
            let mut bad = MAGIC.to_vec();
            serde_json::to_writer(&mut bad, &changed).unwrap();
            let digest = checksum(&bad);
            bad.extend_from_slice(&digest);
            assert_eq!(Csr::decode(&bad, &view()).err(), Some(error));
        }
    }
}
