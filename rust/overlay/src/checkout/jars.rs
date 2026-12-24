// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.
//! The jars whose types this checkout uses for Java, Kotlin and Scala.
//!
//! They are those that the build files on disk name and that a build has downloaded. The
//! first file of these languages in an inventory gets the hash of the set as a mark, `^`.
//! So a view, a baseline and its links with other jars never share a key, and a new jar is
//! a change like an edit of one file. Views of commits and the graphs of a team use none:
//! those must be the same on every machine.
use super::*;
use freecg_extraction::jars::{
    caches::Caches,
    named::{libraries, Library},
    store::{stamp, Stamp, Store},
    Set,
};
use freecg_extraction::parallel;
use std::time::Instant;

/// How often to look for jars that were not there. Those that are there are checked in
/// every scan, and a changed build file is read at once.
const AGAIN: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 10 });

/// A jar with the hash of what it declares.
type Found = (PathBuf, Stamp, String);

#[derive(Default)]
struct State {
    /// The build files with their stamps.
    builds: Vec<(String, Option<Stamp>)>,
    libraries: Vec<Library>,
    paths: Vec<PathBuf>,
    looked: Option<Instant>,
    found: Vec<Found>,
    /// Jars that cannot be used.
    bad: BTreeSet<(PathBuf, Stamp)>,
    anchor: Option<String>,
    key: String,
    loaded: Option<(String, Set)>,
}

pub(super) struct Jars {
    root: PathBuf,
    cache: PathBuf,
    /// A file that is there while jars are used.
    saved: PathBuf,
    store: Store,
    state: Mutex<State>,
}

fn is_jvm(path: &str) -> bool {
    let end = path.rsplit('.').next();
    matches!(end, Some("java" | "kt" | "scala"))
}

impl Jars {
    pub fn of(root: &Path, git: &GitIdentity) -> Result<Self> {
        let name =
            hash(serde_json::to_vec(&(&git.admin_dir, &git.checkout_root)).map_err(storage)?);
        Ok(Self {
            root: git.checkout_root.clone(),
            cache: root.into(),
            saved: root.join(format!("jars-{name}")),
            store: Store::new(root.join("jars")),
            state: Mutex::default(),
        })
    }

    fn caches(&self) -> Caches {
        // Tests must not depend on what this machine has downloaded.
        match cfg!(test) {
            true => Caches::new(Some(self.cache.join("test-maven")), None, None, None),
            false => Caches::of_user(),
        }
    }

    /// Whether the baseline can have types from jars.
    pub fn expected(&self) -> bool {
        self.saved.is_file()
    }

    /// Look at the build files and the jars again.
    pub fn update<'p>(
        &self,
        mut paths: impl Iterator<Item = &'p str>,
        builds: &BTreeSet<String>,
    ) -> Result<()> {
        let mut state = self.state.lock().map_err(storage)?;
        state.anchor = match builds.is_empty() {
            true => None,
            false => paths.find(|path| is_jvm(path)).map(str::to_owned),
        };
        if state.anchor.is_none() {
            *state = State::default();
        } else {
            self.look(&mut state, builds);
        }
        let key = |found: &[Found]| {
            let hashes: Vec<_> = found.iter().map(|jar| jar.2.as_str()).collect();
            hash(json!(hashes).to_string())[..32].to_owned()
        };
        let key = match state.found.is_empty() {
            true => String::new(),
            false => key(&state.found),
        };
        if key != state.key {
            state.loaded = None;
            state.key = key;
        }
        if state.key.is_empty() == self.saved.exists() {
            let _ = match state.key.is_empty() {
                true => fs::remove_file(&self.saved),
                false => fs::write(&self.saved, ""),
            };
        }
        Ok(())
    }

    fn look(&self, state: &mut State, builds: &BTreeSet<String>) {
        let at = |path: &String| (path.clone(), stamp(&self.root.join(path)));
        let builds: Vec<_> = builds.iter().map(at).collect();
        let edited = builds != state.builds;
        if edited {
            let text = |path: &String| fs::read_to_string(self.root.join(path)).ok();
            let texts = builds
                .iter()
                .filter_map(|(p, _)| Some((p.clone(), text(p)?)));
            state.libraries = libraries(&texts.collect::<Vec<_>>());
            state.builds = builds;
        }
        let missing = state.paths.iter().any(|path| !path.is_file());
        if edited || missing || state.looked.is_none_or(|time| time.elapsed() > AGAIN) {
            let caches = self.caches();
            let found = state.libraries.iter().flat_map(|l| caches.find(l));
            state.paths = found.collect();
            state.looked = Some(Instant::now());
        }
        let known = std::mem::take(&mut state.found);
        let new = parallel::map(&state.paths, |path| {
            let stamp = stamp(path)?;
            let same = |jar: &&Found| jar.0 == *path && jar.1 == stamp;
            if let Some(jar) = known.iter().find(same) {
                return Some(Ok(jar.clone()));
            }
            let own = (path.clone(), stamp);
            if state.bad.contains(&own) {
                return None;
            }
            Some(match self.store.hash(path, stamp) {
                Some(hash) => Ok((own.0, own.1, hash)),
                None => Err(own),
            })
        });
        for jar in new.into_iter().flatten() {
            match jar {
                Ok(jar) => state.found.push(jar),
                Err(bad) => drop(state.bad.insert(bad)),
            }
        }
    }

    /// Identity of the set. Empty if there is none.
    pub fn key(&self) -> Result<String> {
        Ok(self.state.lock().map_err(storage)?.key.clone())
    }

    /// The digest of a file, with the mark if it is the one that carries it.
    pub fn marked(&self, path: &str, digest: String) -> String {
        match self.state.lock() {
            Ok(state) if state.anchor.as_deref() == Some(path) && !state.key.is_empty() => {
                format!("{digest}^{}", state.key)
            }
            _ => digest,
        }
    }

    pub fn mark(&self, files: &mut Inventory) -> Result<()> {
        let anchor = self.state.lock().map_err(storage)?.anchor.clone();
        if let Some((path, digest)) = anchor.and_then(|path| files.get_key_value(&path)) {
            let (path, digest) = (path.clone(), self.marked(path, digest.clone()));
            files.insert(path, digest);
        }
        Ok(())
    }

    /// The jars of a view with these files.
    pub fn set(&self, files: &Inventory) -> Result<Set> {
        let mut state = self.state.lock().map_err(storage)?;
        let mark = files.values().find_map(|digest| digest.split_once('^'));
        let Some((_, key)) = mark else {
            return Ok(Set::default());
        };
        if key != state.key {
            return Err(Error::Conflict);
        }
        if let Some((_, set)) = state.loaded.as_ref().filter(|(known, _)| known == key) {
            return Ok(set.clone());
        }
        let jars = parallel::map(&state.found, |(path, stamp, hash)| {
            self.store.load(path, *stamp, hash).map(Arc::new)
        });
        let Some(jars) = jars.into_iter().collect::<Option<Vec<_>>>() else {
            // One went away at this moment. The next scan sees it.
            state.found.clear();
            state.looked = None;
            return Err(Error::Conflict);
        };
        let set = Set(jars);
        state.loaded = Some((key.to_owned(), set.clone()));
        Ok(set)
    }

    /// How many jars this view uses.
    pub fn count(&self, files: &Inventory) -> usize {
        let used = files.values().any(|digest| digest.contains('^'));
        let count = || self.state.lock().map_or(0, |state| state.found.len());
        used.then(count).unwrap_or_default()
    }

    /// Give the memory back.
    pub fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.loaded = None;
        }
    }

    pub fn tidy(&self) {
        self.store.tidy();
    }
}

#[cfg(test)]
mod tests;
