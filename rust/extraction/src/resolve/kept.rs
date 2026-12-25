// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The links of files from one edit to the next.
use super::{list, nodes, script::face::same, Link};
use crate::{
    files::{Doc, FastMap, Files},
    parallel,
    value::Value,
};
use std::{borrow::Cow, sync::Arc};

/// What linking a file gave.
#[derive(Clone)]
pub(super) struct Own {
    links: Vec<Link>,
    /// Places of the open sites in `unresolvedReferences`.
    open: Vec<u32>,
}

impl Own {
    fn of(file: &Value, links: &[Link], open: &[Cow<Value>]) -> Option<Self> {
        // `Hooks::lean` took its links.
        if file["lean"].is_object() {
            return None;
        }
        let mut rest = open.iter().peekable();
        let mut places = Vec::new();
        for (i, site) in list(&file["unresolvedReferences"]).enumerate() {
            let next = rest.next_if(|next| std::ptr::eq(&raw const ***next, site));
            if next.is_some() {
                places.push(u32::try_from(i).ok()?);
            }
        }
        // The others are those that `Snapshot::file` always adds.
        (rest.count() == list(&file["runtime"]).count()).then(|| Self {
            links: links.to_vec(),
            open: places,
        })
    }

    pub(super) fn give<'a>(&self, file: &'a Value) -> (Vec<Link>, Vec<Cow<'a, Value>>) {
        let sites = &file["unresolvedReferences"];
        let open = self.open.iter().map(|i| &sites[*i as usize]);
        let open = open.chain(list(&file["runtime"])).map(Cow::Borrowed);
        (self.links.clone(), open.collect())
    }
}

/// Links by the position of their file. Empty if nothing is known.
#[derive(Default)]
pub struct Kept(Vec<Option<Arc<Own>>>);

impl Kept {
    pub fn any(&self) -> bool {
        self.0.iter().any(Option::is_some)
    }

    pub(super) fn get(&self, position: usize) -> Option<&Arc<Own>> {
        self.0.get(position)?.as_ref()
    }

    /// Keep the links of these files, which are all that were linked again.
    pub(super) fn keep(&mut self, files: &Files, linked: &[usize], links: &super::Links) {
        self.0.resize(files.len(), None);
        let own = parallel::map(linked, |position| {
            let (path, file) = files.at(*position);
            let open = links.unresolved.get(path).map_or(&[][..], Vec::as_slice);
            Own::of(file, &links.edges[*position], open).map(Arc::new)
        });
        for (position, own) in linked.iter().zip(own) {
            self.0[*position] = own;
        }
    }

    pub(super) fn forget(&mut self, positions: &[usize]) {
        for position in positions {
            if let Some(own) = self.0.get_mut(*position) {
                *own = None;
            }
        }
    }

    /// Prepare for the next content of some files. If other files can see a change, or
    /// there are other files than before, nothing is kept.
    pub fn change(&mut self, files: &Files, changes: &[(String, Option<Arc<Doc>>)]) {
        if self.0.is_empty() || changes.is_empty() {
            return;
        }
        let pairs = parallel::map(changes, |(path, new)| {
            let (new, old) = (new.as_ref()?, files.shared(path)?);
            same(old, new).then_some(())?;
            // They have the same nodes in the same order.
            let ids = nodes(old.value()).zip(nodes(new.value()));
            let ids = ids.filter(|(old, new)| old["id"] != new["id"]);
            let ids = ids.filter_map(|(old, new)| Some((old["id"].as_str()?, new["id"].clone())));
            Some((files.position(path)?, ids.collect::<Vec<_>>()))
        });
        let Some(pairs) = pairs.into_iter().collect::<Option<Vec<_>>>() else {
            self.0.clear();
            return;
        };
        let mut moved: FastMap<&str, Value> = FastMap::default();
        for (position, ids) in pairs {
            self.0[position] = None;
            moved.extend(ids);
        }
        if moved.is_empty() {
            return;
        }
        let new = |link: &Link| moved.get(link.target.as_str()?);
        let all: Vec<usize> = (0..self.0.len()).collect();
        let better = parallel::map(&all, |position| {
            let own = self.get(*position)?;
            if !own.links.iter().any(|link| new(link).is_some()) {
                return None;
            }
            let mut own = Own::clone(own);
            for link in &mut own.links {
                if let Some(id) = new(link) {
                    link.target = id.clone();
                }
            }
            Some(Arc::new(own))
        });
        for (own, better) in self.0.iter_mut().zip(better) {
            if better.is_some() {
                *own = better;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    #[test]
    fn links_that_were_given_away_are_not_kept() {
        let file = |lean: Value| json!({"nodes":[],"unresolvedReferences":[],"lean":lean});
        assert!(Own::of(&file(json!({})), &[], &[]).is_none());
        assert!(Own::of(&file(Value::Null), &[], &[]).is_some());
    }
}
