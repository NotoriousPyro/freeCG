// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The links of files from one edit to the next.
use super::{
    list,
    outside::{self, Modules, Outside},
    script::face::{same, shown},
    Link, Part,
};
use crate::{
    files::{Doc, FastMap, Files},
    parallel,
    value::Value,
};
use std::{borrow::Cow, collections::BTreeSet, sync::Arc};

mod added;
mod changed;
mod stored;
pub use added::{less, Again};
pub use changed::{rest, Rest, Texts};
pub use stored::Place;

/// What linking a file gave.
#[derive(Clone)]
pub(super) struct Own {
    links: Part,
    /// Places of the open sites in `unresolvedReferences`.
    open: Vec<u32>,
}

impl Own {
    fn of(file: &Value, links: &Part, open: &[Cow<Value>]) -> Option<Self> {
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
            links: links.clone(),
            open: places,
        })
    }

    pub(super) fn give<'a>(&self, file: &'a Value) -> (Part, Vec<Cow<'a, Value>>) {
        let sites = &file["unresolvedReferences"];
        let open = self.open.iter().map(|i| &sites[*i as usize]);
        let open = open.chain(list(&file["runtime"])).map(Cow::Borrowed);
        (self.links.clone(), open.collect())
    }
}

/// Links by the position of their file. Empty if nothing is known.
#[derive(Default)]
pub struct Kept {
    own: Vec<Option<Arc<Own>>>,
    pub(super) jvm: Outside,
    pub(super) go: Modules,
    /// `rustlang::Index::crates`
    pub(super) crates: u64,
}

impl Kept {
    pub fn any(&self) -> bool {
        self.own.iter().any(Option::is_some)
    }

    pub(super) fn get(&self, position: usize) -> Option<&Arc<Own>> {
        self.own.get(position)?.as_ref()
    }

    /// Keep the links of these files, which are all that were linked again.
    pub(super) fn keep(&mut self, files: &Files, linked: &[usize], links: &super::Links) {
        self.own.resize(files.len(), None);
        let own = parallel::map(linked, |position| {
            let (path, file) = files.at(*position);
            let open = links.unresolved.get(path).map_or(&[][..], Vec::as_slice);
            Own::of(file, &links.edges[*position], open).map(Arc::new)
        });
        for (position, own) in linked.iter().zip(own) {
            self.own[*position] = own;
        }
    }

    pub(super) fn forget(&mut self, positions: &[usize]) {
        for position in positions {
            if let Some(own) = self.own.get_mut(*position) {
                *own = None;
            }
        }
    }

    /// Prepare for the next content of some files. If other files can see a change, the
    /// links of those that mention it go. If nobody knows which those are, or there are
    /// other files than before, nothing is kept.
    pub fn change(
        &mut self,
        files: &Files,
        changes: &[(String, Option<Arc<Doc>>)],
        texts: &dyn Texts,
    ) {
        if self.own.is_empty() || changes.is_empty() {
            return;
        }
        let pairs = parallel::map(changes, |(path, new)| {
            let (new, old) = (new.as_ref()?, files.shared(path)?);
            let equal = |new: &Doc| same(old, new) && added::same_imports(old, new, &self.go.names);
            let position = files.position(path)?;
            if equal(new) {
                return Some((position, moved(old, new), BTreeSet::new()));
            }
            let alike = |rest: &Rest| {
                let (old, new) = (&rest.old, &rest.new);
                same(old, new) && added::same_imports(old, new, &self.go.names)
            };
            if let Some(rest) = rest(path, (old, new), texts).filter(alike) {
                return Some((position, moved(&rest.old, &rest.new), rest.names));
            }
            // The text from before may be lost.
            let again = |path: &str, edit: &dyn Fn(&str) -> Option<String>| {
                texts.read(path, &edit(&texts.now(path)?)?)
            };
            let (new, names) = less(path, (old, new), &again).filter(|(new, _)| equal(new))?;
            Some((position, moved(old, &new), names))
        });
        let Some(pairs) = pairs.into_iter().collect::<Option<Vec<_>>>() else {
            self.own.clear();
            return;
        };
        let mut moved: FastMap<String, Value> = FastMap::default();
        let mut names = BTreeSet::new();
        for (position, ids, own) in pairs {
            self.own[position] = None;
            moved.extend(ids);
            names.extend(own);
        }
        let language = |path: &String| files.shared(path).and_then(|doc| shown(doc.value()).next());
        let families = changes
            .iter()
            .filter_map(|(path, _)| language(path)?["language"].as_str());
        let families: BTreeSet<&str> = families.map(changed::family).collect();

        let Some(reached) = changed::reached(files, names, &families, texts) else {
            self.own.clear();
            return;
        };
        self.forget(&reached.into_iter().collect::<Vec<_>>());
        if moved.is_empty() {
            return;
        }
        let new = |link: &Link| moved.get(link.target.as_str()?);
        let all: Vec<usize> = (0..self.own.len()).collect();
        let better = parallel::map(&all, |position| {
            let own = self.get(*position)?;
            if !own.links.iter().any(|link| new(link).is_some()) {
                return None;
            }
            let mut own = Own::clone(own);
            for link in Arc::make_mut(&mut own.links) {
                if let Some(id) = new(link) {
                    link.target = id.clone();
                }
            }
            Some(Arc::new(own))
        });
        for (own, better) in self.own.iter_mut().zip(better) {
            if better.is_some() {
                *own = better;
            }
        }
    }
}

/// Ids that differ in two versions with the same nodes in the same order.
fn moved(old: &Doc, new: &Doc) -> Vec<(String, Value)> {
    let ids = shown(old.value()).zip(shown(new.value()));
    let ids = ids.filter(|(old, new)| old["id"] != new["id"]);
    ids.filter_map(|(old, new)| Some((old["id"].as_str()?.to_owned(), new["id"].clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    #[test]
    fn links_that_were_given_away_are_not_kept() {
        let file = |lean: Value| json!({"nodes":[],"unresolvedReferences":[],"lean":lean});
        assert!(Own::of(&file(json!({})), &Part::default(), &[]).is_none());
        assert!(Own::of(&file(Value::Null), &Part::default(), &[]).is_some());
    }

    #[test]
    fn java_files_are_linked_again_by_group() {
        use crate::{jars, local::Extractor, resolve};
        use std::sync::Mutex;
        let read = |path: &str, text: &str| -> Arc<Doc> {
            let file = Extractor::Native.extract_for_resolution(path, "java", text);
            Arc::new(file.unwrap().into())
        };
        let name = |i: usize| format!("T{i:02}.java");
        let text = |i: usize, body: &str| {
            let next = (i + 1) % 70;
            format!("import lib.Box;\nclass T{i:02} {{\n  T{next:02} next() {{ {body} return null; }}\n  void go() {{ next().next().go(); }}\n}}\n")
        };
        let class = |class: &str, member: &str| {
            format!("C\tlib/{class}\t-\t{class}\tLjava/lang/Object;\n{member}\n")
        };
        let jar = class("Box", "ms\tother\t()Llib/Other;") + &class("Other", "");
        let mut set = jars::Set(vec![Arc::new(jars::Jar::of(jar))]);
        let mut texts: Vec<String> = (0..70).map(|i| text(i, "")).collect();
        let kept = Mutex::new(Kept::default());
        let link = |texts: &[String], set: &jars::Set, edit: Option<usize>| -> Vec<bool> {
            let docs = texts.iter().enumerate();
            let docs = docs.map(|(i, text)| (name(i), read(&name(i), text)));
            let mut files: Files = docs
                .map(|(path, doc)| (path, doc.value().clone()))
                .collect();
            files.set_libraries(set.clone());
            if let Some(i) = edit {
                // The files from before, which only have the next content of one more.
                let mut kept = kept.lock().unwrap();
                kept.own[i] = None;
            }
            let place = |id: &str| {
                let nodes = |i: usize| list(&files.at(i).1["nodes"]).enumerate();
                let mut all = (0..files.len()).flat_map(|i| nodes(i).map(move |n| (i, n)));
                let (file, (at, _)) = all.find(|(_, (_, node))| node["id"] == *id)?;
                Some((file, at))
            };
            // Another process goes on, which reads the jars again.
            let read = |stored: &[u8]| Kept::read(stored, &files);
            let stored = kept.lock().unwrap().write(&place);
            if let Some(read) = read(&stored) {
                let mut now = kept.lock().unwrap();
                assert_eq!(read.own.len(), now.own.len());
                for (read, own) in read.own.iter().zip(&now.own) {
                    let parts = |own: &Arc<Own>| (own.links.clone(), own.open.clone());
                    assert_eq!(read.as_ref().map(parts), own.as_ref().map(parts));
                }
                assert!(read.own.iter().any(Option::is_some));
                *now = read;
                let short = &stored[..stored.len() - 1];
                assert!(Kept::read(short, &files).is_none());
            } else {
                assert!(stored.is_empty());
            }
            let before = kept.lock().unwrap().own.clone();
            let hooks = resolve::Hooks {
                kept: Some(&kept),
                ..Default::default()
            };
            let part = resolve::links_of(&files, None, &hooks).0;
            let all = resolve::links_of(&files, None, &Default::default()).0;
            assert_eq!(part.edges, all.edges);
            assert_eq!(part.unresolved, all.unresolved);
            let now = &kept.lock().unwrap().own;
            assert!(now.iter().all(Option::is_some));
            let same = |i: usize| {
                let old = before.get(i).and_then(Option::as_ref);
                old.is_some_and(|old| Arc::ptr_eq(old, now[i].as_ref().unwrap()))
            };
            (0..texts.len()).map(same).collect()
        };
        assert!(link(&texts, &set, None).iter().all(|same| !same));
        assert!(link(&texts, &set, None).iter().all(|same| *same));
        texts[40] = text(40, "go();");
        let same = link(&texts, &set, Some(40));
        let expected: Vec<bool> = (0..70).map(|i| !(32..64).contains(&i)).collect();
        assert_eq!(same, expected);
        // The code asks for more of the library, so all files can know more.
        texts[40] = text(40, "Box.other();");
        assert!(link(&texts, &set, Some(40)).iter().all(|same| !same));
        // The same jar, read again.
        set.0[0] = Arc::new(jars::Jar::of(set.0[0].text().to_owned()));
        assert!(link(&texts, &set, None).iter().all(|same| *same));
        set.0.clear();
        assert!(link(&texts, &set, None).iter().all(|same| !same));
    }
}
