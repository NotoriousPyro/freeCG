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
use std::{
    borrow::Cow,
    ops::RangeInclusive,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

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

/// The sums of the edges to and from each node, which threads add to.
type Ends = [AtomicU64; 4];

fn add_to(ends: &Ends, first: usize, sum: Sum) {
    ends[first].fetch_add(sum[0], Ordering::Relaxed);
    ends[first + 1].fetch_add(sum[1], Ordering::Relaxed);
}

impl Baseline {
    /// Several threads read a large baseline, so that the first edit does not wait
    /// for it. A sum does not depend on the order of its edges.
    pub fn read(base: &SqliteReader, cancel: &AtomicBool) -> Result<Self> {
        let sql = format!(
            "SELECT {},rowid FROM nodes WHERE rowid BETWEEN ? AND ? ORDER BY rowid",
            COLUMNS.join(",")
        );
        let parts = base.scan(|db, rowids| {
            let mut row = RowDigest::default();
            let mut out: Vec<(i64, Box<str>, Sum)> = Vec::new();
            let mut stmt = db.prepare(&sql)?;
            let mut rows = stmt.query([rowids.start(), rowids.end()])?;
            while let Some(r) = rows.next()? {
                if check(cancel).is_err() {
                    break;
                }
                for i in 0..COLUMNS.len() {
                    row.push(r.get_ref(i)?);
                }
                let id = r.get_ref(0)?.as_str()?.into();
                out.push((r.get(COLUMNS.len())?, id, row.finish()));
            }
            Ok(out)
        })?;
        check(cancel)?;
        let mut out = Self::default();
        // By slot, and the slot of each rowid.
        let mut ids: Vec<Box<str>> = Vec::new();
        let mut slots: Vec<u32> = Vec::new();
        for (rowid, id, sum) in parts.into_iter().flatten() {
            let rowid = usize::try_from(rowid).map_err(|_| Error::Corrupt)?;
            slots.resize(rowid, u32::MAX);
            slots.push(ids.len() as u32);
            ids.push(id);
            out.slots.push([sum, [0; 2], [0; 2]]);
        }
        let ends: Vec<Ends> = (ids.iter())
            .map(|_| std::array::from_fn(|_| AtomicU64::new(0)))
            .collect();
        // Whether every edge has both nodes.
        let read = |db: &rusqlite::Connection, sql: &str, rowids: Option<RangeInclusive<i64>>| {
            let mut row = RowDigest::default();
            let mut stmt = db.prepare(sql)?;
            let mut rows = match rowids {
                Some(rowids) => stmt.query([rowids.start(), rowids.end()])?,
                None => stmt.query([])?,
            };
            let mut complete = true;
            while let Some(r) = rows.next()? {
                if check(cancel).is_err() {
                    break;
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
                add_to(&ends[target], 0, sum);
                add_to(&ends[source], 2, sum);
            }
            Ok(complete)
        };
        let complete = match base.edges_from()? {
            Some(sql) => base.scan(|db, rowids| read(db, sql, Some(rowids)))?,
            None => vec![base.query(|db| read(db, base.all_edges(), None))?],
        };
        check(cancel)?;
        for (slot, ends) in out.slots.iter_mut().zip(ends) {
            let [a, b, c, d] = ends.map(AtomicU64::into_inner);
            (slot[1], slot[2]) = ([a, b], [c, d]);
        }
        out.numbers = ids.into_iter().zip(0..).collect();
        let complete = complete.iter().all(|part| *part);
        complete.then_some(out).ok_or(Error::Corrupt)
    }
}

/// The sums of the edges in a file: from each of its nodes, and the sum of each edge with
/// its target.
pub(crate) struct Sums {
    outgoing: Vec<Sum>,
    incoming: Vec<(Number, Sum)>,
}

/// The digest of each node of a file. Some have none.
pub(crate) type Nodes = Vec<Option<Sum>>;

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
    let to = |target: Number, sum: Sum| {
        for (total, part) in incoming[target as usize].iter().zip(sum) {
            total.fetch_add(part, Ordering::Relaxed);
        }
    };
    let read = |digest: &mut RowDigest, file: &usize, to: &mut dyn FnMut(Number, Sum)| {
        let numbers = graph.numbers(*file);
        let mut own = vec![[0; 2]; numbers.len()];
        let edges = &graph.edges[*file];
        for r in edges.iter() {
            let label = edges.label(r);
            digest.text(Some(graph.id(r.source)));
            digest.text(Some(graph.id(r.target)));
            digest.text(Some(label.kind.as_str()));
            digest.number(r.line());
            digest.number(r.column());
            digest.text(label.metadata.as_deref());
            digest.text(label.provenance.as_ref().map(Text::as_str));
            let sum = digest.finish();
            add(&mut own[(r.source - numbers.start) as usize], sum);
            to(r.target, sum);
        }
        own
    };
    let outgoing = parallel::map_with(&files, RowDigest::default, |digest, file| {
        if !graph.lasting {
            return Cow::Owned(read(digest, file, &mut |target, sum| to(target, sum)));
        }
        let sums = graph.edges[*file].sums.get_or_init(|| {
            let mut incoming = Vec::new();
            let outgoing = read(digest, file, &mut |target, sum| {
                incoming.push((target, sum))
            });
            incoming.shrink_to_fit();
            Sums { outgoing, incoming }
        });
        sums.incoming
            .iter()
            .for_each(|(target, sum)| to(*target, *sum));
        Cow::Borrowed(&sums.outgoing)
    });
    check(cancel)?;

    let kept: Vec<AtomicBool> = base.slots.iter().map(|_| AtomicBool::new(false)).collect();
    let work: Vec<_> = files.iter().zip(&outgoing).collect();
    let changed = parallel::map_with(&work, RowDigest::default, |digest, (file, outgoing)| {
        let mut changed: Vec<(Number, usize)> = Vec::new();
        let mut read = || -> Result<Nodes> {
            let sums = graph.numbers(**file).map(|number| {
                let Some(cells) = graph.cells(number)? else {
                    return Ok(None);
                };
                for cell in &cells {
                    digest.push(cell.into());
                }
                Ok(Some(digest.finish()))
            });
            sums.collect()
        };
        // A new name of a node comes from other files.
        let nodes = &graph.edges[**file].nodes;
        let nodes = match nodes.get().filter(|_| graph.names.is_empty()) {
            Some(known) => Cow::Borrowed(known),
            None if graph.lasting && graph.names.is_empty() => {
                let own = read()?;
                Cow::Borrowed(nodes.get_or_init(|| own))
            }
            None => Cow::Owned(read()?),
        };
        let nodes = graph.numbers(**file).zip(nodes.iter());
        for ((number, node), outgoing) in nodes.zip(outgoing.iter()) {
            let Some(node) = node else {
                continue;
            };
            let [a, b] = &incoming[number as usize];
            let incoming = [a.load(Ordering::Relaxed), b.load(Ordering::Relaxed)];
            let old = match base.numbers.get(graph.id(number)) {
                Some(old) => {
                    kept[*old as usize].store(true, Ordering::Relaxed);
                    &base.slots[*old as usize]
                }
                None => &ABSENT,
            };
            let new = [*node, incoming, *outgoing];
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
