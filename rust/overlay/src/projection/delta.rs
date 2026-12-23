// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which nodes and edge lists of a graph differ from the baseline. Readers sort
//! every list by a total order, so two lists are equal if they hold the same
//! edges. A sum over the digests of the edges tells that in any order.
use super::{NativeGraph, Number, COLUMNS};
use crate::{check, edge_text, node_text};
use freecg_contracts::{Direction, Error, Result};
use freecg_extraction::{files::FastMap, parallel, value::Text};
use freecg_sqlite::SqliteReader;
use rusqlite::types::ValueRef;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

type Sum = [u64; 2];

fn add(sum: &mut Sum, other: Sum) {
    sum[0] = sum[0].wrapping_add(other[0]);
    sum[1] = sum[1].wrapping_add(other[1]);
}

/// A digest of one row. Every value has its type and length in front.
#[derive(Default)]
struct RowDigest(Vec<u8>);

impl RowDigest {
    fn push(&mut self, value: ValueRef<'_>) {
        let (kind, bytes): (u8, &[u8]) = match value {
            ValueRef::Null => (0, &[]),
            ValueRef::Integer(n) => {
                self.0.push(1);
                return self.0.extend(n.to_le_bytes());
            }
            ValueRef::Real(n) => {
                self.0.push(2);
                return self.0.extend(n.to_le_bytes());
            }
            ValueRef::Text(text) => (3, text),
            ValueRef::Blob(blob) => (4, blob),
        };
        self.0.push(kind);
        self.0.extend((bytes.len() as u64).to_le_bytes());
        self.0.extend(bytes);
    }

    fn text(&mut self, text: Option<&str>) {
        self.push(text.map_or(ValueRef::Null, |t| ValueRef::Text(t.as_bytes())));
    }

    fn number(&mut self, n: Option<u32>) {
        self.push(n.map_or(ValueRef::Null, |n| ValueRef::Integer(n.into())));
    }

    fn finish(&mut self) -> Sum {
        let digest = Sha256::digest(&self.0);
        self.0.clear();
        let (words, _) = digest.as_chunks::<8>();
        [u64::from_le_bytes(words[0]), u64::from_le_bytes(words[1])]
    }
}

/// The digests of every node of the baseline and of its two edge lists. The
/// baseline does not change, so one pass over it serves every later edit.
#[derive(Default)]
pub(crate) struct Baseline {
    numbers: FastMap<Box<str>, u32>,
    /// Node, incoming and outgoing edges, as the slots of a delta.
    slots: Vec<[Sum; 3]>,
}

const ABSENT: [Sum; 3] = [[0; 2]; 3];

impl Baseline {
    pub fn read(base: &SqliteReader, cancel: &AtomicBool) -> Result<Self> {
        let mut out = Self::default();
        let mut row = RowDigest::default();
        let mut complete = true;
        // By slot, and the slot of each rowid.
        let mut ids: Vec<Box<str>> = Vec::new();
        let mut slots: Vec<u32> = Vec::new();
        base.query(|db| {
            let sql = format!(
                "SELECT {},rowid FROM nodes ORDER BY rowid",
                COLUMNS.join(",")
            );
            let mut stmt = db.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if check(cancel).is_err() {
                    return Ok(());
                }
                for i in 0..COLUMNS.len() {
                    row.push(r.get_ref(i)?);
                }
                slots.resize(r.get(COLUMNS.len())?, u32::MAX);
                slots.push(ids.len() as u32);
                ids.push(r.get_ref(0)?.as_str()?.into());
                out.slots.push([row.finish(), [0; 2], [0; 2]]);
            }
            let mut stmt = db.prepare(base.all_edges())?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if check(cancel).is_err() {
                    return Ok(());
                }
                let end = |column| -> rusqlite::Result<Option<usize>> {
                    let rowid: Option<usize> = r.get(column)?;
                    let slot = rowid.and_then(|rowid| slots.get(rowid));
                    Ok(slot
                        .map(|slot| *slot as usize)
                        .filter(|slot| *slot < ids.len()))
                };
                let (Some(source), Some(target)) = (end(0)?, end(1)?) else {
                    complete = false;
                    continue;
                };
                row.text(Some(&ids[source]));
                row.text(Some(&ids[target]));
                for i in 2..7 {
                    row.push(r.get_ref(i)?);
                }
                let sum = row.finish();
                add(&mut out.slots[target][1], sum);
                add(&mut out.slots[source][2], sum);
            }
            Ok(())
        })?;
        check(cancel)?;
        out.numbers = ids.into_iter().zip(0..).collect();
        complete.then_some(out).ok_or(Error::Corrupt)
    }
}

/// One replaced slot of a node: its ID, the slot and the stored text.
pub(crate) type Change = (String, usize, String);

/// The rows of a delta from the baseline to a graph, by ID and slot.
pub(crate) fn changes(
    base: &Baseline,
    graph: &NativeGraph<'_>,
    cancel: &AtomicBool,
) -> Result<Vec<Change>> {
    let incoming: Vec<[AtomicU64; 2]> = (graph.own.nodes.iter())
        .map(|_| [AtomicU64::new(0), AtomicU64::new(0)])
        .collect();
    let files: Vec<usize> = (0..graph.own.files.len()).collect();
    let outgoing = parallel::map_with(&files, RowDigest::default, |digest, file| {
        let numbers = graph.numbers(*file);
        let mut own = vec![[0; 2]; numbers.len()];
        let edges = &graph.edges[*file];
        for r in edges.iter() {
            let label = edges.label(r);
            digest.text(Some(graph.id(r.source)));
            digest.text(Some(graph.id(r.target)));
            digest.text(Some(label.kind.as_str()));
            digest.number(r.line);
            digest.number(r.column);
            digest.text(label.metadata.as_deref());
            digest.text(label.provenance.as_ref().map(Text::as_str));
            let sum = digest.finish();
            add(&mut own[(r.source - numbers.start) as usize], sum);
            for (total, part) in incoming[r.target as usize].iter().zip(sum) {
                total.fetch_add(part, Ordering::Relaxed);
            }
        }
        own
    });
    check(cancel)?;

    let kept: Vec<AtomicBool> = base.slots.iter().map(|_| AtomicBool::new(false)).collect();
    let work: Vec<_> = files.iter().zip(&outgoing).collect();
    let changed = parallel::map_with(&work, RowDigest::default, |digest, (file, outgoing)| {
        let mut changed: Vec<(Number, usize)> = Vec::new();
        for (number, outgoing) in graph.numbers(**file).zip(outgoing.iter()) {
            let Some(cells) = graph.cells(number)? else {
                continue;
            };
            for cell in &cells {
                digest.push(cell.into());
            }
            let [a, b] = &incoming[number as usize];
            let incoming = [a.load(Ordering::Relaxed), b.load(Ordering::Relaxed)];
            let old = match base.numbers.get(graph.id(number)) {
                Some(old) => {
                    kept[*old as usize].store(true, Ordering::Relaxed);
                    &base.slots[*old as usize]
                }
                None => &ABSENT,
            };
            let new = [digest.finish(), incoming, *outgoing];
            changed.extend((0..3).filter(|i| new[*i] != old[*i]).map(|i| (number, i)));
        }
        Ok(changed)
    });
    check(cancel)?;

    let mut lists: FastMap<(Number, usize), Vec<_>> = FastMap::default();
    let mut out: Vec<Change> = Vec::new();
    for file in changed {
        for (number, slot) in file? {
            if slot == 0 {
                out.push((graph.id(number).into(), 0, node_text(graph.node(number)?)?));
            } else {
                lists.insert((number, slot), Vec::new());
            }
        }
    }
    // One pass over all edges finds the incoming ones.
    let found = parallel::map(&graph.edges, |rows| {
        let ends = |r: &super::Row| [(r.target, 1), (r.source, 2)];
        rows.iter()
            .flat_map(|r| ends(r).map(|end| (end, r)))
            .filter(|(end, _)| lists.contains_key(end))
            .map(|(end, r)| (end, graph.edge((r, rows.label(r)))))
            .collect::<Vec<_>>()
    });
    for (end, edge) in found.into_iter().flatten() {
        lists.entry(end).or_default().push(edge);
    }
    for ((number, slot), mut edges) in lists {
        let direction = [Direction::Incoming, Direction::Outgoing][slot - 1];
        direction.sort(&mut edges);
        out.push((graph.id(number).into(), slot, edge_text(edges)?));
    }
    let removed = |old: u32| !kept[old as usize].load(Ordering::Relaxed);
    if (0..kept.len() as u32).any(removed) {
        for (id, old) in base.numbers.iter().filter(|(_, old)| removed(**old)) {
            let old = *old as usize;
            // A stored [] overrides all inherited edges.
            out.push((id.to_string(), 0, node_text(None)?));
            let lists = (1..3).filter(|slot| base.slots[old][*slot] != ABSENT[*slot]);
            out.extend(lists.map(|slot| (id.to_string(), slot, "[]".into())));
        }
    }
    out.sort_unstable();
    check(cancel)?;
    Ok(out)
}
