// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

const FIXTURE: &str = include_str!("v1.tsv");
struct Rows(View, Vec<Edge>);
struct Index(View, HashMap<String, Vec<Edge>>, AtomicUsize);

fn fixture(repo: &str, generation: u64) -> Rows {
    let edges = FIXTURE
        .lines()
        .filter_map(|s| {
            let fields: Vec<_> = s.split_whitespace().collect();
            (fields[0].parse::<u64>().unwrap() == generation).then(|| Edge {
                source: fields[1].into(),
                target: fields[2].into(),
                kind: "calls".into(),
                line: fields[3].parse().ok(),
                column: None,
                metadata: None,
                provenance: None,
            })
        })
        .collect();
    Rows(
        View {
            repository: repo.into(),
            generation,
        },
        edges,
    )
}
fn nodes(ids: &[Id]) -> Vec<Option<Node>> {
    ids.iter()
        .map(|id| {
            (id != "missing").then(|| Node {
                id: id.clone(),
                kind: "function".into(),
                name: id.clone(),
                file: "f.ts".into(),
                line: 1,
                column: 0,
                attributes: "{}".into(),
            })
        })
        .collect()
}
impl Reader for Rows {
    fn view(&self) -> &View {
        &self.0
    }
    fn nodes(&self, ids: &[Id], _: &AtomicBool) -> Result<Vec<Option<Node>>> {
        Ok(nodes(ids))
    }
    fn edges(&self, ids: &[Id], d: Direction, _: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
        Ok(ids
            .iter()
            .map(|id| {
                let mut rows: Vec<_> = self
                    .1
                    .iter()
                    .filter(|e| d.endpoints(e).0 == id)
                    .cloned()
                    .collect();
                d.sort(&mut rows);
                rows
            })
            .collect())
    }
}
impl From<&Rows> for Index {
    fn from(r: &Rows) -> Self {
        let mut map = HashMap::<String, Vec<Edge>>::new();
        for e in &r.1 {
            for d in [Direction::Incoming, Direction::Outgoing] {
                map.entry(format!("{d:?}:{}", d.endpoints(e).0))
                    .or_default()
                    .push(e.clone());
            }
        }
        Self(r.0.clone(), map, AtomicUsize::new(0))
    }
}
impl Reader for Index {
    fn view(&self) -> &View {
        &self.0
    }
    fn nodes(&self, ids: &[Id], _: &AtomicBool) -> Result<Vec<Option<Node>>> {
        Ok(nodes(ids))
    }
    fn edges(&self, ids: &[Id], d: Direction, _: &AtomicBool) -> Result<Vec<Vec<Edge>>> {
        self.2.fetch_add(1, Relaxed);
        Ok(ids
            .iter()
            .map(|id| {
                let mut rows = self
                    .1
                    .get(&format!("{d:?}:{id}"))
                    .cloned()
                    .unwrap_or_default();
                d.sort(&mut rows);
                rows
            })
            .collect())
    }
}
fn consumer(r: &dyn Reader, fast: Option<&dyn Reader>) {
    let ids = ["a", "missing", "b", "a"].map(String::from);
    let c = AtomicBool::new(false);
    let ns = r.nodes(&ids, &c).unwrap();
    assert_eq!(ns.len(), 4);
    assert!(ns[1].is_none());
    assert_eq!(ns[0], ns[3]);
    let out = adjacency(r, fast, &ids, Direction::Outgoing, &c).unwrap();
    let inc = adjacency(r, fast, &ids, Direction::Incoming, &c).unwrap();
    assert_eq!(out[0], inc[2]);
    assert_eq!(out[0], out[3]);
    assert!(out[1].is_empty() && inc[1].is_empty());
    assert_eq!(
        out[0].iter().map(|e| e.line).collect::<Vec<_>>(),
        [None, Some(2), Some(2), Some(10)]
    );
}
#[test]
fn interchangeable() {
    let r = fixture("project", 1);
    let i = Index::from(&r);
    consumer(&r, None);
    assert_eq!(i.2.load(Relaxed), 0);
    consumer(&r, Some(&i));
    assert_eq!(i.2.load(Relaxed), 2);
    consumer(&i, None);
}
#[test]
fn isolation() {
    let r = fixture("project", 1);
    for other in [fixture("project", 2), fixture("fork", 1)] {
        let i = Index::from(&other);
        consumer(&r, Some(&i));
        assert_eq!(i.2.load(Relaxed), 0);
    }
    assert_eq!(
        adjacency(&r, None, &[], Direction::Incoming, &AtomicBool::new(true)),
        Err(Error::Cancelled)
    );
}
