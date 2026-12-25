// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The changes of an edit of other files in a large project of Lean, without its Lean
//! files. All that is not Lean is linked twice, as the baseline has it and as it is now.
//! What differs is then changed in the links of the baseline, which has those of Lean too.
//!
//! No other language sees a declaration of Lean, but a file can name a Lean file. So those
//! that an edited file names take part, both times as they were.
use super::{
    part::{is_lean, needs_all, Known, Rows},
    *,
};
use crate::{edge_text, node_text};
use freecg_contracts::Edge;
use freecg_extraction::files::name_of;
use std::collections::HashMap;

/// So many named Lean files are no longer a small part.
const NAMED: usize = 4096;
/// Nodes to compare at once.
const BATCH: usize = 4096;

/// What an edit of a list of links took out and put in, applied to the same list with more
/// links. `None` if they do not fit together.
fn applied(all: &[Edge], old: &[Edge], new: &[Edge]) -> Option<Vec<Edge>> {
    let mut added: Vec<&Edge> = new.iter().collect();
    let mut now = all.to_vec();
    for edge in old {
        match added.iter().position(|e| *e == edge) {
            Some(at) => drop(added.swap_remove(at)),
            None => drop(now.swap_remove(now.iter().position(|e| e == edge)?)),
        }
    }
    if added.iter().any(|edge| now.contains(edge)) {
        return None;
    }
    now.extend(added.into_iter().cloned());
    Some(now)
}

impl Checkout {
    /// As `part`, for the changed files that are not Lean.
    pub(super) fn others(
        &self,
        view: &View,
        files: &Inventory,
        changed: &BTreeSet<String>,
        known: &Known,
        cancel: &AtomicBool,
    ) -> Result<Option<Rows>> {
        // Types from jars belong to a view and not to a file.
        if self.libraries(files) > 0 || self.libraries(&self.inventory) > 0 {
            return needs_all("library jars give types");
        }
        let lean = |path: &String| is_lean(&self.project, path);
        let own = |side: &Inventory| -> Vec<(String, String)> {
            let own = side.iter().filter(|(path, _)| !lean(path));
            own.map(|(path, digest)| (path.clone(), digest.clone()))
                .collect()
        };
        phase("view: read other files");
        let gone: Vec<_> = (changed.iter())
            .filter(|path| self.inventory.contains_key(*path))
            .cloned()
            .collect();
        let Some(before) = self.before(&gone, cancel)? else {
            return needs_all("the old version of a file is not stored");
        };
        let (now, parsed) = self.decoded(&own(files), cancel)?;

        let mut paths: HashMap<&str, Vec<&String>> = HashMap::new();
        for path in files
            .keys()
            .chain(self.inventory.keys())
            .filter(|p| lean(p))
        {
            paths.entry(name_of(path)).or_default().push(path);
        }
        let mut named: BTreeSet<&String> = BTreeSet::new();
        let edited = now.iter().filter(|(path, _)| changed.contains(path));
        for (_, doc) in edited.chain(&before) {
            doc.each_name(&mut |name| {
                named.extend(paths.get(name).into_iter().flatten());
                false
            });
        }
        if named.len() > NAMED {
            return needs_all("an edited file names too many Lean files");
        }
        let there =
            |path: &&String| files.contains_key(*path) == self.inventory.contains_key(*path);
        if !named.iter().all(there) {
            return needs_all("an edited file names a Lean file that came or went");
        }
        let named: Vec<_> = named.into_iter().cloned().collect();
        let Some(named) = self.before(&named, cancel)? else {
            return needs_all("the old version of a file is not stored");
        };

        let side = |docs: Vec<(String, Arc<Doc>)>| {
            let mut side = Files::new();
            side.change(docs.into_iter().map(|(path, doc)| (path, Some(doc))));
            side
        };
        let mut old: Vec<_> = (now.iter())
            .filter(|(path, _)| !changed.contains(path))
            .cloned()
            .collect();
        old.extend(before);
        old.extend(named.iter().cloned());
        let old = side(old);
        let new = side(now.into_iter().chain(named).collect());
        let old = NativeGraph::build(view.clone(), &old)?;
        let new = NativeGraph::build(view.clone(), &new)?;
        phase("view: compare");
        let Some(rows) = self.moved(&old, &new, cancel)? else {
            return needs_all("the links depend on other passes");
        };
        let open = |graph: &NativeGraph<'_>| {
            let sites = graph.unresolved.values().flatten();
            let open = sites.filter(|site| site["referenceName"].as_str() != Some(RUN_TIME_NAME));
            open.count()
        };
        let unlinked = (known.unlinked + open(&new)).checked_sub(open(&old));
        Ok(Some((rows, unlinked.ok_or(Error::Corrupt)?, parsed)))
    }

    /// What differs between two graphs, as rows on top of the baseline.
    fn moved(
        &self,
        old: &NativeGraph<'_>,
        new: &NativeGraph<'_>,
        cancel: &AtomicBool,
    ) -> Result<Option<Vec<Change>>> {
        let alive: BTreeSet<Id> = new.ids().into_iter().collect();
        let mut ids: BTreeSet<Id> = old.ids().into_iter().collect();
        ids.extend(alive.iter().cloned());
        let ids: Vec<Id> = ids.into_iter().collect();
        let mut out: Vec<Change> = Vec::new();
        for ids in ids.chunks(BATCH) {
            let [was, now] = [old.nodes(ids, cancel)?, new.nodes(ids, cancel)?];
            for (at, id) in ids
                .iter()
                .enumerate()
                .filter(|(at, _)| was[*at] != now[*at])
            {
                let known = self.base.nodes(std::slice::from_ref(id), cancel)?;
                if known.first() != Some(&was[at]) {
                    return Ok(None);
                }
                out.push((id.clone(), 0, node_text(now[at].clone())?));
            }
            for (slot, direction) in [(1, Direction::Incoming), (2, Direction::Outgoing)] {
                let was = old.edges(ids, direction, cancel)?;
                let now = new.edges(ids, direction, cancel)?;
                let differ: Vec<usize> = (0..ids.len()).filter(|at| was[*at] != now[*at]).collect();
                let names: Vec<Id> = differ.iter().map(|at| ids[*at].clone()).collect();
                let known = self.base.edges(&names, direction, cancel)?;
                for (at, known) in differ.into_iter().zip(known) {
                    let Some(mut all) = applied(&known, &was[at], &now[at]) else {
                        return Ok(None);
                    };
                    if !alive.contains(&ids[at]) && !all.is_empty() {
                        return Ok(None);
                    }
                    direction.sort(&mut all);
                    out.push((ids[at].clone(), slot, edge_text(all)?));
                }
            }
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_edit_of_links_keeps_those_of_others() {
        let edge = |line| Edge {
            source: "a".into(),
            target: "b".into(),
            kind: "calls".into(),
            line: Some(line),
            column: None,
            metadata: None,
            provenance: None,
        };
        let list = |lines: &[u32]| lines.iter().map(|line| edge(*line)).collect::<Vec<_>>();
        let after = |all: &[u32], old: &[u32], new: &[u32]| {
            let mut now = applied(&list(all), &list(old), &list(new))?;
            Direction::Outgoing.sort(&mut now);
            Some(now.iter().filter_map(|e| e.line).collect::<Vec<_>>())
        };
        assert_eq!(after(&[1, 2, 9], &[1, 2], &[2, 3]), Some(vec![2, 3, 9]));
        assert_eq!(after(&[1], &[1], &[]), Some(vec![]));
        // The baseline lacks a link that it should have, or has a new one already.
        assert_eq!(after(&[2], &[1, 2], &[2]), None);
        assert_eq!(after(&[1, 3], &[1], &[1, 3]), None);
    }
}
