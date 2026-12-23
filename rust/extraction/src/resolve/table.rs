// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lookups by name or id over all nodes of a snapshot, made on several threads.
use super::{nodes, Files};
use crate::files::{Fast, FastMap};
use crate::{parallel, value::Value};
use std::hash::{Hash, Hasher};

/// A hash table in parts that threads can fill independently.
pub struct Table<'a, V>(Vec<FastMap<&'a str, V>>);

/// Declarations by name, in path then extraction order.
pub(super) type Names<'a> = Table<'a, Vec<&'a Value>>;

const PARTS: usize = 32;
/// Files that one thread reads at a time.
const BATCH: usize = 128;

fn part(key: &str, parts: usize) -> usize {
    if parts == 1 {
        return 0;
    }
    let mut hash = Fast::default();
    key.hash(&mut hash);
    // The maps themselves use the low and the highest bits.
    (hash.finish() >> 40) as usize % parts
}

impl<'a, V> Default for Table<'a, V> {
    fn default() -> Self {
        Self(vec![FastMap::default()])
    }
}

impl<'a, V> Table<'a, V> {
    pub fn get(&self, key: &str) -> Option<&V> {
        self.0[part(key, self.0.len())].get(key)
    }

    pub fn get_key_value(&self, key: &str) -> Option<(&'a str, &V)> {
        let (key, value) = self.0[part(key, self.0.len())].get_key_value(key)?;
        Some((key, value))
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// In no particular order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.0.iter().flat_map(FastMap::values)
    }
}

impl<'a, V: Default> Table<'a, V> {
    pub fn slot(&mut self, key: &'a str) -> &mut V {
        let part = part(key, self.0.len());
        self.0[part].entry(key).or_default()
    }
}

impl<'a, V: Default + Send> Table<'a, V> {
    /// Combine what `read` finds in each file, in path order. It gets the
    /// position of the file too.
    pub fn gather<T: Send>(
        files: &'a Files,
        read: impl Fn(usize, &'a Value, &mut dyn FnMut(&'a str, T)) + Sync,
        add: impl Fn(&mut V, T) + Sync,
    ) -> Self {
        let batches = parallel::ranges(files.len(), BATCH);
        let parts = if batches.len() < 2 { 1 } else { PARTS };
        let mut found = parallel::map(&batches, |batch| {
            let mut found: Vec<Vec<(&'a str, T)>> = Vec::new();
            found.resize_with(parts, Vec::new);
            for i in batch.clone() {
                read(i, files.at(i).1, &mut |key, value| {
                    found[part(key, parts)].push((key, value));
                });
            }
            found
        });
        let lists: Vec<_> = (0..parts)
            .map(|i| {
                let lists = found.iter_mut().map(|f| std::mem::take(&mut f[i]));
                std::sync::Mutex::new(lists.collect::<Vec<_>>())
            })
            .collect();
        Self(parallel::map(&lists, |lists| {
            let mut table = FastMap::<_, V>::default();
            let lists = std::mem::take(&mut *lists.lock().expect("one user"));
            for (key, value) in lists.into_iter().flatten() {
                add(table.entry(key).or_default(), value);
            }
            table
        }))
    }
}

impl<'a> Names<'a> {
    /// Nodes that pass a test, by name.
    pub fn of(files: &'a Files, test: impl Fn(&Value) -> bool + Sync) -> Self {
        Self::gather(
            files,
            |_, file, emit| {
                for node in nodes(file).filter(|n| test(n)) {
                    if let Some(name) = node["name"].as_str() {
                        emit(name, node);
                    }
                }
            },
            |pool, node| pool.push(node),
        )
    }
}

impl<'a> Names<'a> {
    pub fn sort_by_key<K: Ord>(&mut self, key: impl Fn(&'a Value) -> K + Sync) {
        let parts: Vec<_> = self.0.iter_mut().map(std::sync::Mutex::new).collect();
        parallel::map(&parts, |part| {
            let mut part = part.lock().expect("one user");
            for pool in part.values_mut().filter(|p| p.len() > 1) {
                pool.sort_by_cached_key(|n| key(n));
            }
        });
    }
}

/// Nodes by id. A repeated id means the last one.
pub(super) type Ids<'a> = Table<'a, Option<&'a Value>>;

impl<'a> Ids<'a> {
    /// Without those of Lean files, which only their own links name.
    pub fn new(files: &'a Files) -> Self {
        Self::gather(
            files,
            |_, file, emit| {
                for node in nodes(file).filter(|_| !file["lean"].is_object()) {
                    emit(node["id"].as_str().unwrap_or_default(), node);
                }
            },
            |slot, node| *slot = Some(node),
        )
    }

    pub fn node(&self, id: &str) -> Option<&'a Value> {
        *self.get(id)?
    }
}

impl<'a> FromIterator<(&'a str, Vec<&'a Value>)> for Names<'a> {
    fn from_iter<I: IntoIterator<Item = (&'a str, Vec<&'a Value>)>>(items: I) -> Self {
        Self(vec![items.into_iter().collect()])
    }
}
