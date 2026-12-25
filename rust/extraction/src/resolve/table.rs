// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lookups by name or id over all nodes of a snapshot, made on several threads.
use super::{nodes, ranking::AMBIGUOUS_LIMIT, Files};
use crate::files::{Fast, FastMap};
use crate::{parallel, value::Value};
use hashbrown::hash_table::{Entry, HashTable};
use std::{
    hash::{Hash, Hasher},
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

/// A hash table in parts that threads can fill independently.
pub struct Table<'a, V> {
    parts: Vec<FastMap<&'a str, V>>,
    /// Indexes of the long lists, for `Names` in path order. Without them all is
    /// found one by one.
    crowds: FastMap<&'a str, Crowd>,
    ordered: bool,
}

/// Declarations by name, in path then extraction order.
pub(super) type Names<'a> = Table<'a, Vec<&'a Value>>;

/// Declarations with a name that many share. A call of it must not visit them all.
#[derive(Default)]
struct Crowd {
    /// Methods by qualified name, and by the name before their own.
    qualified: OnceLock<Box<[u32]>>,
    owners: OnceLock<Box<[u32]>>,
    /// What passes each test from any file. `None` if that is more than ranking takes.
    passing: [OnceLock<Option<Box<[u32]>>>; 5],
}

/// More declarations than this get an index.
const CROWD: usize = 64;

/// The tests of `Names::passing`. Each table uses one closure for each.
#[derive(Clone, Copy)]
pub enum Test {
    Reachable,
    Script,
    Visible,
    Function,
    VisibleFunction,
}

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
        vec![FastMap::default()].into()
    }
}

impl<'a, V> From<Vec<FastMap<&'a str, V>>> for Table<'a, V> {
    fn from(parts: Vec<FastMap<&'a str, V>>) -> Self {
        Self {
            parts,
            crowds: FastMap::default(),
            ordered: false,
        }
    }
}

impl<'a, V> Table<'a, V> {
    pub fn get(&self, key: &str) -> Option<&V> {
        self.parts[part(key, self.parts.len())].get(key)
    }

    pub fn get_key_value(&self, key: &str) -> Option<(&'a str, &V)> {
        let (key, value) = self.parts[part(key, self.parts.len())].get_key_value(key)?;
        Some((key, value))
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// In no particular order.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.parts.iter().flat_map(FastMap::values)
    }
}

impl<'a, V: Default> Table<'a, V> {
    pub fn slot(&mut self, key: &'a str) -> &mut V {
        self.crowds.clear();
        self.ordered = false;
        let part = part(key, self.parts.len());
        self.parts[part].entry(key).or_default()
    }
}

impl<'a, V: Default + Send> Table<'a, V> {
    /// Free many lists, which one thread takes long for. Nothing is found afterwards.
    pub fn clear(&mut self) {
        parallel::map_owned(std::mem::take(self).parts, |_, part| drop(part));
    }

    /// Combine what `read` finds in each file, in path order. It gets the
    /// position of the file too.
    pub fn gather<T: Send>(
        files: &'a Files,
        read: impl Fn(usize, &'a Value, &mut dyn FnMut(&'a str, T)) + Sync,
        add: impl Fn(&mut V, T) + Sync,
    ) -> Self {
        let all: Vec<_> = (0..files.len()).collect();
        Self::gather_at(files, &all, read, add)
    }

    /// As `gather`, of the files at some positions, in order.
    fn gather_at<T: Send>(
        files: &'a Files,
        positions: &[usize],
        read: impl Fn(usize, &'a Value, &mut dyn FnMut(&'a str, T)) + Sync,
        add: impl Fn(&mut V, T) + Sync,
    ) -> Self {
        let batches: Vec<_> = positions.chunks(BATCH).collect();
        let parts = if batches.len() < 2 { 1 } else { PARTS };
        let mut found = parallel::map(&batches, |batch| {
            let mut found: Vec<Vec<(&'a str, T)>> = Vec::new();
            found.resize_with(parts, Vec::new);
            for i in batch.iter().copied() {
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
        let tables = parallel::map(&lists, |lists| {
            let mut table = FastMap::<_, V>::default();
            let lists = std::mem::take(&mut *lists.lock().expect("one user"));
            for (key, value) in lists.into_iter().flatten() {
                add(table.entry(key).or_default(), value);
            }
            table
        });
        tables.into()
    }
}

impl<'a> Names<'a> {
    /// Nodes that pass a test, by name.
    pub fn of(files: &'a Files, test: impl Fn(&Value) -> bool + Sync) -> Self {
        let all: Vec<_> = (0..files.len()).collect();
        Self::at(files, &all, test)
    }

    /// As `of`. No node of a file at another position passes the test.
    pub fn at(files: &'a Files, positions: &[usize], test: impl Fn(&Value) -> bool + Sync) -> Self {
        let ordered = AtomicBool::new((1..files.len()).all(|i| files.at(i - 1).0 < files.at(i).0));
        let mut names = Self::gather_at(
            files,
            positions,
            |at, file, emit| {
                let path = files.at(at).0;
                for node in nodes(file).filter(|n| test(n)) {
                    if let Some(name) = node["name"].as_str() {
                        if node["filePath"] != path {
                            ordered.store(false, Ordering::Relaxed);
                        }
                        emit(name, node);
                    }
                }
            },
            |pool, node| pool.push(node),
        );
        names.ordered = ordered.into_inner();
        if names.ordered {
            let pools = names.parts.iter().flatten();
            let long = pools.filter(|(_, pool)| pool.len() > CROWD);
            names.crowds = long.map(|(name, _)| (*name, Crowd::default())).collect();
        }
        names
    }

    fn pool(&self, name: &str) -> &[&'a Value] {
        self.get(name).map_or(&[], Vec::as_slice)
    }

    /// The declarations of a name in a file, in order. There can be others too.
    pub fn within(&self, name: &str, path: &str) -> &[&'a Value] {
        let pool = self.pool(name);
        if !self.ordered || pool.len() <= CROWD {
            return pool;
        }
        let of = |n: &'a Value| n["filePath"].as_str().unwrap_or_default();
        let start = pool.partition_point(|n| of(n) < path);
        let len = pool[start..].partition_point(|n| of(n) == path);
        &pool[start..start + len]
    }

    /// Methods of a name with this key, in order. The key of a method does not change.
    fn keyed<'s>(
        &'s self,
        name: &str,
        key: &'s str,
        index: impl Fn(&Crowd) -> &OnceLock<Box<[u32]>>,
        of: impl Fn(&'a Value) -> Option<&'a str> + Copy + 's,
    ) -> impl Iterator<Item = &'a Value> + Clone + 's {
        let mut pool = self.pool(name);
        let all = pool;
        let mut found: &[u32] = &[];
        if let Some(crowd) = self.crowds.get(name) {
            let sorted = index(crowd).get_or_init(|| {
                let method = |i: &u32| all[*i as usize]["kind"] == "method";
                let mut list: Vec<u32> = (0..all.len() as u32).filter(method).collect();
                list.sort_by_key(|i| of(all[*i as usize]));
                list.into()
            });
            let start = sorted.partition_point(|i| of(all[*i as usize]) < Some(key));
            let len = sorted[start..].partition_point(|i| of(all[*i as usize]) == Some(key));
            found = &sorted[start..start + len];
            pool = &[];
        }
        let found = found.iter().map(|i| all[*i as usize]);
        let methods = found.chain(pool.iter().copied());
        methods.filter(move |n| n["kind"] == "method" && of(n) == Some(key))
    }

    /// Methods of a name with this qualified name.
    pub fn qualified<'s>(
        &'s self,
        name: &str,
        full: &'s str,
    ) -> impl Iterator<Item = &'a Value> + Clone + 's {
        self.keyed(
            name,
            full,
            |c| &c.qualified,
            |n| n["qualifiedName"].as_str(),
        )
    }

    /// Methods of a name with this name before their own.
    pub fn owned<'s>(
        &'s self,
        name: &str,
        owner: &'s str,
    ) -> impl Iterator<Item = &'a Value> + Clone + 's {
        self.keyed(name, owner, |c| &c.owners, owner_of)
    }

    /// The declarations of a name that pass a test at a site in `path`, in order, or
    /// `None` if they are more than ranking takes. What passes at no path (`""`) must
    /// pass at any, and what is in another file must pass equally at both.
    pub fn passing(
        &self,
        name: &str,
        path: &str,
        kind: Test,
        test: impl Fn(&str, &Value) -> bool,
    ) -> Option<Vec<&'a Value>> {
        let pool = self.pool(name);
        let crowd = self
            .crowds
            .get(name)
            .filter(|_| pool.len() > AMBIGUOUS_LIMIT);
        let Some(crowd) = crowd else {
            let passing = pool.iter().copied().filter(|n| test(path, n));
            let found: Vec<_> = passing.take(AMBIGUOUS_LIMIT + 1).collect();
            return (found.len() <= AMBIGUOUS_LIMIT).then_some(found);
        };
        let open = crowd.passing[kind as usize].get_or_init(|| {
            let passing = (0..pool.len() as u32).filter(|i| test("", pool[*i as usize]));
            let found: Vec<_> = passing.take(AMBIGUOUS_LIMIT + 1).collect();
            (found.len() <= AMBIGUOUS_LIMIT).then(|| found.into())
        });
        let open = open.as_deref()?.iter().map(|i| pool[*i as usize]);
        let of = |n: &'a Value| n["filePath"].as_str().unwrap_or_default();
        let before = open.clone().take_while(|n| of(n) < path);
        let own = self.within(name, path).iter().copied();
        let after = open.clone().skip_while(|n| of(n) <= path);
        let found: Vec<_> = before
            .chain(own.filter(|n| test(path, n)))
            .chain(after)
            .collect();
        (found.len() <= AMBIGUOUS_LIMIT).then_some(found)
    }
}

/// Things by a text that they hold themselves, such as nodes by id. A place takes the
/// size of the thing, without the text and its length. Threads fill it in parts.
pub struct Compact<T> {
    parts: Vec<HashTable<T>>,
}

fn hash_of(key: &str) -> u64 {
    let mut hash = Fast::default();
    key.hash(&mut hash);
    hash.finish()
}

impl<T: Copy + Send> Compact<T> {
    /// What `read` finds in each file, in path order. `again` gets a thing and a later one
    /// with the same key.
    pub fn gather<'a>(
        files: usize,
        read: impl Fn(usize, &mut dyn FnMut(T)) + Sync,
        key: impl Fn(T) -> &'a str + Sync,
        again: impl Fn(&mut T, T) + Sync,
    ) -> Self {
        let all: Vec<_> = (0..files).collect();
        let batches: Vec<_> = all.chunks(BATCH).collect();
        let parts = if batches.len() < 2 { 1 } else { PARTS };
        let mut found = parallel::map(&batches, |batch| {
            let mut found: Vec<Vec<(u64, T)>> = Vec::new();
            found.resize_with(parts, Vec::new);
            for file in batch.iter().copied() {
                read(file, &mut |thing| {
                    let hash = hash_of(key(thing));
                    found[(hash >> 40) as usize % parts].push((hash, thing));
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
        let parts = parallel::map(&lists, |lists| {
            let lists = std::mem::take(&mut *lists.lock().expect("one user"));
            let mut table = HashTable::with_capacity(lists.iter().map(Vec::len).sum());
            for (hash, thing) in lists.into_iter().flatten() {
                let own = key(thing);
                match table.entry(hash, |t| key(*t) == own, |t| hash_of(key(*t))) {
                    Entry::Occupied(mut slot) => again(slot.get_mut(), thing),
                    Entry::Vacant(slot) => {
                        slot.insert(thing);
                    }
                }
            }
            table
        });
        Self { parts }
    }

    pub fn get<'a>(&self, name: &str, key: impl Fn(T) -> &'a str) -> Option<T> {
        let hash = hash_of(name);
        let part = &self.parts[(hash >> 40) as usize % self.parts.len()];
        part.find(hash, |t| key(*t) == name).copied()
    }
}

/// The part of a qualified name before the last.
pub(super) fn owner_of(node: &Value) -> Option<&str> {
    let mut parts = node["qualifiedName"].as_str()?.rsplit([':', '.']);
    parts.by_ref().filter(|s| !s.is_empty()).nth(1)
}

impl<'a> Names<'a> {
    pub fn sort_by_key<K: Ord>(&mut self, key: impl Fn(&'a Value) -> K + Sync) {
        self.crowds.clear();
        self.ordered = false;
        let parts: Vec<_> = self.parts.iter_mut().map(std::sync::Mutex::new).collect();
        parallel::map(&parts, |part| {
            let mut part = part.lock().expect("one user");
            for pool in part.values_mut().filter(|p| p.len() > 1) {
                pool.sort_by_cached_key(|n| key(n));
            }
        });
    }
}

/// Nodes by id. A repeated id means the last one.
pub(super) struct Ids<'a>(Compact<&'a Value>);

fn id_of(node: &Value) -> &str {
    node["id"].as_str().unwrap_or_default()
}

impl<'a> Ids<'a> {
    /// Without those of Lean files, which only their own links name.
    pub fn new(files: &'a Files) -> Self {
        Self(Compact::gather(
            files.len(),
            |at, emit| {
                let file = files.at(at).1;
                if !file["lean"].is_object() {
                    nodes(file).for_each(emit);
                }
            },
            id_of,
            |slot, node| *slot = node,
        ))
    }

    pub fn node(&self, id: &str) -> Option<&'a Value> {
        self.0.get(id, id_of)
    }
}

impl<'a> FromIterator<(&'a str, Vec<&'a Value>)> for Names<'a> {
    fn from_iter<I: IntoIterator<Item = (&'a str, Vec<&'a Value>)>>(items: I) -> Self {
        vec![items.into_iter().collect()].into()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{exact_of, receiver};
    use super::*;
    use crate::value::json;

    /// Files that share the names of their classes, methods and functions. The path
    /// decides what each one has.
    fn files(count: usize) -> Files {
        let file = |i: usize| {
            let path = format!(
                "d{}/f{i}{}",
                i % 7,
                if i.is_multiple_of(11) { ".d.ts" } else { ".ts" }
            );
            let language = if i.is_multiple_of(5) {
                "javascript"
            } else {
                "typescript"
            };
            let node = |at: usize, kind: &str, name: &str, qualified: &str| {
                json!({"id":format!("{path}:{at}"),"kind":kind,"name":name,"filePath":path,
                    "qualifiedName":qualified,"language":language,"startLine":at,
                    "endLine":if at == 1 { 9 } else { at },"isExported":i.is_multiple_of(3)})
            };
            let own = format!("Part{}", i % 40);
            let kind = ["class", "interface", "function"][i % 3];
            let mut nodes = vec![
                node(1, kind, &own, &own),
                node(2, "method", "run", &format!("{own}::run")),
                node(3, "method", "run", "Handler::run"),
                node(4, "class", "Handler", "Handler"),
                node(5, "function", "run", &format!("{own}::run")),
            ];
            if i.is_multiple_of(13) {
                nodes.push(node(6, "function", "run", "run"));
            }
            if i.is_multiple_of(2) {
                nodes.remove(2);
            }
            (path, json!({"nodes":nodes}))
        };
        (0..count)
            .map(file)
            .collect::<Vec<_>>()
            .into_iter()
            .collect()
    }

    #[test]
    fn ids_mean_the_last_node_in_few_and_many_files() {
        for count in [3, 1000] {
            let file = |i: usize| {
                let nodes = json!([{"id":format!("n{i}")}, {"id":"same","at":i}]);
                (format!("f{i:04}"), json!({"nodes":nodes}))
            };
            let files: Files = (0..count)
                .map(file)
                .collect::<Vec<_>>()
                .into_iter()
                .collect();
            let ids = Ids::new(&files);
            for i in 0..count {
                let id = format!("n{i}");
                assert_eq!(ids.node(&id).unwrap()["id"], id.as_str());
            }
            assert_eq!(
                ids.node("same").unwrap()["at"].as_u64(),
                Some(count as u64 - 1)
            );
            assert!(ids.node("other").is_none());
        }
    }

    #[test]
    fn long_lists_give_what_a_scan_finds() {
        for count in [30, 700, 2100] {
            let files = files(count);
            let fast = Names::of(&files, |_| true);
            assert!(fast.ordered);
            let mut slow = Names::of(&files, |_| true);
            slow.crowds.clear();
            slow.ordered = false;
            let same = |a: Option<super::super::Hit>, b: Option<super::super::Hit>| {
                let of = |h: super::super::Hit| (h.node["id"].clone(), h.strategy, h.confidence);
                assert_eq!(a.map(of), b.map(of));
            };
            for i in (0..count).step_by(count / 30) {
                let path = files.at(i).0;
                for kind in ["calls", "function_ref"] {
                    let from = format!("{path}:5");
                    let site = json!({"referenceName":"run","referenceKind":kind,"line":5,
                        "fromNodeId":from});
                    for bare in [false, true] {
                        let find = |names| exact_of(names, &files, path, "typescript", &site, bare);
                        same(find(&fast), find(&slow));
                    }
                }
                for name in [
                    "Part7.run",
                    "part8.run",
                    "Handler.run",
                    "Part39.run",
                    "none.run",
                ] {
                    let mut site = json!({"referenceName":name,"referenceKind":"calls"});
                    let find = |names: &Names, site: &Value| {
                        let hit = receiver::resolve(names, path, "typescript", site)?;
                        Some((hit.node["id"].as_str()?.to_owned(), hit.strategy))
                    };
                    assert_eq!(find(&fast, &site), find(&slow, &site));
                    site["receiverType"] = name.split('.').next().unwrap().into();
                    assert_eq!(find(&fast, &site), find(&slow, &site));
                }
                let of_path = |names: &Names| {
                    let found = names.within("run", path).iter();
                    let own = found.filter(|n| n["filePath"] == path);
                    own.map(|n| n["id"].clone()).collect::<Vec<_>>()
                };
                assert_eq!(of_path(&fast), of_path(&slow));
            }
        }
    }
}
