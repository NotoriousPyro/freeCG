// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! One local checkout, kept current between queries.
use crate::cache;
#[cfg(windows)]
use crate::watch::Watch;
use freecg_contracts::{log::note, phase, Error};
use freecg_extraction::notebook;
use freecg_overlay::{
    catalog::{Catalog, History, Symbol},
    checkout::{committed, config, Checkout, Extractor, RunTimeName, Snapshot},
};
use freecg_worktrees::{
    discover, history,
    inventory::{self, Project},
    refs, GitIdentity, Status,
};
use serde_json::Value;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How edges of the committed baseline are read.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Traversal {
    #[default]
    Direct,
    /// Experimental. Reads SQLite until the snapshot is ready.
    Csr,
    /// Like `Csr`, but opening a workspace waits for the snapshot.
    CsrWait,
}

impl std::str::FromStr for Traversal {
    type Err = ();
    fn from_str(name: &str) -> Result<Self, ()> {
        match name {
            "direct" => Ok(Self::Direct),
            "csr" => Ok(Self::Csr),
            "csr-wait" => Ok(Self::CsrWait),
            _ => Err(()),
        }
    }
}

pub struct Workspace {
    cache: PathBuf,
    traversal: Traversal,
    checkout: Checkout,
    pub root: PathBuf,
    pub head: String,
    /// Files parsed to build the committed baseline. Zero when it was reused.
    pub base_parsed: usize,
    pub catalog: Catalog,
    pub project: Project,
    history: Mutex<Option<(String, Arc<History>)>>,
    #[cfg(windows)]
    watch: Option<Watch>,
}

/// Where the indexes of local clones are kept below the cache directory.
const LOCAL: &str = "freecg-local-v1";

fn explain(cache: &Path, step: &str, e: Error) -> String {
    let damaged = |detail: &str| {
        let folder = cache.join(LOCAL).display().to_string();
        format!(
            "{step}: {detail}. The cache may be damaged. Stop every freecg process, delete {} and try again",
            folder.trim_start_matches(r"\\?\")
        )
    };
    match e {
        Error::Cancelled => "cancelled".into(),
        Error::Conflict => format!("{step}: files kept changing while they were read"),
        Error::WrongView => format!("{step}: the Git checkout moved or changed"),
        Error::Unsupported => format!("{step}: nothing here can be indexed"),
        Error::Corrupt => damaged("inconsistent data"),
        // The words of SQLite for a file that it cannot read.
        Error::Storage(detail)
            if detail.contains("malformed") || detail.contains("not a database") =>
        {
            damaged(&detail)
        }
        Error::Storage(detail) => format!("{step}: {detail}"),
    }
}

/// A private directory for one build. The lock beside it is held until the
/// build ends, however it ends.
struct Scratch {
    dir: PathBuf,
    lock: PathBuf,
    _held: File,
}

const BUILD: &str = "freecg-build-";

impl Scratch {
    fn new(cache: &Path) -> std::io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Containers that share a cache can also share process IDs.
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = cache.join(format!(
            "{BUILD}{}-{time}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let lock = dir.with_extension("lock");
        let held = File::create_new(&lock)?;
        held.lock()?;
        fs::create_dir(&dir)?;
        Ok(Self {
            dir,
            lock,
            _held: held,
        })
    }

    fn remove(self) -> std::io::Result<()> {
        fs::remove_dir_all(&self.dir)?;
        drop(self._held);
        fs::remove_file(self.lock)
    }
}

/// Delete what killed builds left behind. Older versions made no lock, so
/// their directories have to be a day old. Failures can wait for another run.
fn sweep(cache: &Path) {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    for entry in fs::read_dir(cache).into_iter().flatten().flatten() {
        let dir = entry.path();
        let ours = entry.file_name().to_string_lossy().starts_with(BUILD);
        if !ours || !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let lock = dir.with_extension("lock");
        let abandoned = match File::open(&lock) {
            Ok(file) => file.try_lock().is_ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (entry.metadata())
                .and_then(|m| m.modified())
                .is_ok_and(|time| time.elapsed().is_ok_and(|age| age > DAY)),
            Err(_) => false,
        };
        if abandoned && fs::remove_dir_all(&dir).is_ok() {
            let _ = fs::remove_file(lock);
        }
    }
}

/// Run a build with a private path for its database.
fn staged<T>(
    cache: &Path,
    build: impl FnOnce(&Path) -> freecg_contracts::Result<T>,
) -> Result<T, String> {
    sweep(cache);
    let scratch = Scratch::new(cache).map_err(|e| format!("scratch: {e}"))?;
    let built = build(&scratch.dir.join("base.db"));
    (scratch.remove()).map_err(|e| format!("scratch cleanup: {e}"))?;
    built.map_err(|e| explain(cache, "index", e))
}

/// One commit of a clone. No checkout is read or changed.
pub struct Committed {
    git: GitIdentity,
    pub catalog: Catalog,
}

impl Committed {
    pub fn open(
        cache: &Path,
        repo: &Path,
        commit: &str,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let extractor = Extractor::Recovering;
        let fail = |e| explain(cache, "Git commit", e);
        let at = |config: &Value| discover(repo, config).and_then(|git| git.at(commit));
        let project = Project::committed(&at(&Value::Null).map_err(fail)?).map_err(fail)?;
        let config = config(&extractor, &project);
        let git = at(&config).map_err(fail)?;
        let root = cache::child(cache, LOCAL, true)?;
        let snapshot = staged(cache, |backup| {
            committed(&root, &git, backup, &config, cancel, extractor, project)
        })?;
        // Only the project's own name is taken from disk. It adjusts ranking.
        let catalog = Catalog::new(snapshot, &git.checkout_root, cancel)
            .map_err(|e| explain(cache, "catalog", e))?;
        Ok(Self { git, catalog })
    }

    /// Text of an indexed file, with line endings normalized to LF.
    pub fn source(&self, path: &str) -> Option<String> {
        let expected = self.catalog.snapshot().files.get(path)?;
        let raw = refs::blob(&self.git, path).ok()??;
        let bytes = inventory::matching(raw, expected)?;
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        Some(notebook::readable(path, text))
    }
}

impl Workspace {
    /// Index the checkout containing `repo`, reusing the committed baseline of
    /// any linked worktree at the same commit.
    pub fn open(
        cache: &Path,
        repo: &Path,
        traversal: Traversal,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let extractor = Extractor::Recovering;
        let fail = |e| explain(cache, "Git checkout", e);
        let root = discover(repo, &Value::Null).map_err(fail)?.checkout_root;
        let project = Project::load(&root);
        if project.log {
            cache::log(cache);
        }
        // A number that tells projects apart and not which they are.
        let hash = root.to_string_lossy().bytes().fold(5381_u16, |hash, byte| {
            hash.wrapping_mul(33) ^ u16::from(byte)
        });
        note("open project", &[("number", hash.into())]);
        let config = config(&extractor, &project);
        let git = discover(&root, &config).map_err(fail)?;
        if git.status == Status::Ambiguous {
            return Err("Git checkout: this worktree was moved. Run `git worktree repair`".into());
        }
        cache::outside(cache, &git)?;
        // Before the first scan, so that no later change is missed.
        #[cfg(windows)]
        let watch = Watch::start(&git, &project);
        cache::remember(cache, &git);
        let root = cache::child(cache, LOCAL, true)?;
        let mut again = true;
        let (checkout, base_parsed, catalog) = loop {
            let (checkout, base_parsed) = staged(cache, |backup| {
                Checkout::attach(
                    &root,
                    &git.checkout_root,
                    backup,
                    &config,
                    cancel,
                    Extractor::Recovering,
                    project.clone(),
                )
            })?;
            let checkout = match traversal {
                Traversal::Direct => checkout,
                Traversal::Csr => checkout.with_csr(false),
                Traversal::CsrWait => checkout.with_csr(true),
            };
            phase("view");
            let view = (cache, &*git.checkout_root, &project);
            // The first scan can find a build that the baseline does not know.
            match current(&checkout, view, again, cancel)? {
                Some(catalog) => break (checkout, base_parsed, catalog),
                None => again = false,
            }
        };
        phase("summary");
        let run_time = checkout.run_time_names(catalog.snapshot(), cancel);
        let run_time = run_time.map_or(0, |places| places.len());
        cache::summarize(cache, &git, &git.head, &catalog, run_time);
        Ok(Self {
            cache: cache.into(),
            traversal,
            checkout,
            head: git.head,
            root: git.checkout_root,
            base_parsed,
            catalog,
            project,
            history: Mutex::default(),
            #[cfg(windows)]
            watch,
        })
        .inspect(|_| note("project is open", &[]))
    }

    /// Give back what only makes the next edit faster.
    pub fn rest(&mut self) {
        let _ = self.checkout.rest();
    }

    /// The process ends now. Leave its memory to the system, which frees it at once.
    pub fn leave(&self) {
        self.checkout.leave();
    }

    /// Bring the view up to date with the files on disk and with HEAD. `force`
    /// scans even if the file watcher saw no change.
    pub fn refresh(&mut self, force: bool, cancel: &AtomicBool) -> Result<(), String> {
        if Project::load(&self.root) != self.project {
            note("settings changed", &[]);
            *self = Self::open(&self.cache, &self.root, self.traversal, cancel)?;
            return Ok(());
        }
        #[cfg(windows)]
        if let Some(watch) = &mut self.watch {
            let git = discover(&self.root, &Value::Null)
                .map_err(|e| explain(&self.cache, "Git checkout", e))?;
            if watch.quiet(&git) && git.head == self.head && !force {
                return Ok(());
            }
        }
        #[cfg(not(windows))]
        let _ = force;
        let result = self.scan(cancel);
        #[cfg(windows)]
        if let (Err(_), Some(watch)) = (&result, &mut self.watch) {
            watch.expire();
        }
        result
    }

    /// Tell the dashboard about the current view.
    fn summarize(&self, cancel: &AtomicBool) {
        if let Ok(git) = discover(&self.root, &Value::Null) {
            let run_time = self.run_time_names(cancel).len();
            cache::summarize(&self.cache, &git, &self.head, &self.catalog, run_time);
        }
    }

    fn scan(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        let changed = match self.checkout.refresh(self.catalog.snapshot(), cancel) {
            Ok(None) => return Ok(()),
            Ok(Some(snapshot)) => Ok(Some(snapshot)),
            // An editor saved a file during the scan.
            Err(Error::Conflict) => {
                note("files changed during the scan", &[]);
                Ok(None)
            }
            Err(e) => Err(e),
        };
        match changed {
            Ok(snapshot) => {
                let catalog = match snapshot {
                    Some(snapshot) => catalog(snapshot, &self.root, &self.project, cancel)
                        .map(Some)
                        .map_err(|e| explain(&self.cache, "catalog", e))?,
                    None => self.current(cancel)?,
                };
                self.show(catalog, cancel)
            }
            // HEAD moved. Usually the open baseline still serves.
            Err(Error::WrongView) => {
                note("the commit or a build changed", &[]);
                if self.checkout.follow(cancel).unwrap_or(false) {
                    self.head = self.checkout.head().into();
                    let catalog = self.current(cancel)?;
                    return self.show(catalog, cancel);
                }
                self.show(None, cancel)
            }
            Err(e) => Err(explain(&self.cache, "sync", e)),
        }
    }

    fn current(&self, cancel: &AtomicBool) -> Result<Option<Catalog>, String> {
        let view = (&*self.cache, &*self.root, &self.project);
        current(&self.checkout, view, true, cancel)
    }

    /// Take over a view. Without one the checkout is opened again.
    fn show(&mut self, catalog: Option<Catalog>, cancel: &AtomicBool) -> Result<(), String> {
        match catalog {
            Some(catalog) => {
                self.catalog = catalog;
                self.summarize(cancel);
            }
            None => *self = Self::open(&self.cache, &self.root, self.traversal, cancel)?,
        }
        Ok(())
    }

    fn run_time_names(&self, cancel: &AtomicBool) -> Vec<RunTimeName> {
        let found = self
            .checkout
            .run_time_names(self.catalog.snapshot(), cancel);
        found.unwrap_or_default()
    }

    /// One line if code in the language of these symbols picks what to call
    /// while it runs, so that uses of them can be missing. It names the
    /// nearest such place.
    pub fn run_time_note(&self, symbols: &[Symbol], cancel: &AtomicBool) -> Option<String> {
        let called = |n: &&Symbol| {
            matches!(
                n.kind.as_str(),
                "function" | "method" | "class" | "module" | "component"
            )
        };
        let symbols: Vec<&Symbol> = symbols.iter().filter(called).collect();
        if symbols.is_empty() {
            return None;
        }
        let shared = |a: &str, b: &str| {
            let same = a.split('/').zip(b.split('/')).take_while(|(a, b)| a == b);
            same.count()
        };
        let near = |place: &RunTimeName| {
            let same = symbols
                .iter()
                .filter(|n| family(&n.detail.language) == family(&place.language));
            same.map(|n| shared(&n.file, &place.path)).max()
        };
        let mut found: Vec<(usize, RunTimeName)> = (self.run_time_names(cancel).into_iter())
            .filter_map(|place| Some((near(&place)?, place)))
            .collect();
        // Stable, so equally near places stay in path order.
        found.sort_by_key(|(near, _)| std::cmp::Reverse(*near));
        let (_, first) = found.first()?;
        let it = match symbols.len() {
            1 => "this",
            _ => "these",
        };
        let more = match found.len() - 1 {
            0 => String::new(),
            1 => ", as does 1 other place".into(),
            n => format!(", as do {n} other places"),
        };
        Some(format!(
            "Note: {}:{} picks what to call at run time{more}, so {it} may have uses that are not listed.",
            first.path, first.line
        ))
    }

    /// The commits up to the current one, read once.
    pub fn history(&self) -> Option<Arc<History>> {
        let mut known = self.history.lock().ok()?;
        if known.as_ref().is_none_or(|(head, _)| *head != self.head) {
            // Without them an answer is worse, but still an answer.
            let commits = history::commits(&self.root, &self.head).unwrap_or_default();
            *known = Some((self.head.clone(), Arc::new(History::new(commits))));
        }
        known.as_ref().map(|(_, history)| history.clone())
    }

    /// Text of an indexed file, or `None` if it changed after this view was
    /// made. Line endings are normalized to LF.
    pub fn source(&self, path: &str) -> Option<String> {
        let expected = self.catalog.snapshot().files.get(path)?;
        let raw = fs::read(self.root.join(path)).ok()?;
        let bytes = inventory::matching(raw, expected)?;
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        Some(notebook::readable(path, text))
    }
}

/// Languages that call each other directly.
fn family(language: &str) -> &str {
    match language {
        "typescript" | "tsx" | "javascript" | "jsx" | "vue" | "svelte" | "astro" => "script",
        "java" | "kotlin" | "scala" => "jvm",
        other => other,
    }
}

fn catalog(
    snapshot: Snapshot,
    root: &Path,
    project: &Project,
    cancel: &AtomicBool,
) -> freecg_contracts::Result<Catalog> {
    Ok(Catalog::new(snapshot, root, cancel)?.with_aside(project.aside()?))
}

/// An editor can save a file during the scan. Try again before giving up. With `near`
/// there is no view if another baseline would serve better.
fn current(
    checkout: &Checkout,
    (cache, root, project): (&Path, &Path, &Project),
    near: bool,
    cancel: &AtomicBool,
) -> Result<Option<Catalog>, String> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let found = match near {
            true => checkout.sync_near(cancel),
            false => checkout.sync(cancel).map(Some),
        };
        match found {
            Err(Error::Conflict) if attempts < 4 => {}
            Err(e) => return Err(explain(cache, "sync", e)),
            Ok(None) => return Ok(None),
            Ok(Some(snapshot)) => {
                return catalog(snapshot, root, project, cancel)
                    .map(Some)
                    .map_err(|e| explain(cache, "catalog", e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_builds_are_removed_and_running_ones_stay() {
        let cache = std::env::temp_dir().join(format!("freecg-sweep-{}", process::id()));
        fs::create_dir(&cache).unwrap();
        let running = Scratch::new(&cache).unwrap();
        // A killed process keeps its files but not its lock.
        let killed = cache.join("freecg-build-1-2-3");
        fs::create_dir(&killed).unwrap();
        fs::write(killed.join("base.db"), "partial").unwrap();
        fs::write(killed.with_extension("lock"), "").unwrap();
        // This could belong to a running older version.
        let older = cache.join("freecg-build-4-5");
        fs::create_dir(&older).unwrap();
        assert!(staged(&cache, |path| Ok(path.to_owned())).is_ok());
        assert!(!killed.exists() && !killed.with_extension("lock").exists());
        assert!(running.dir.is_dir() && older.is_dir());
        running.remove().unwrap();
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    fn a_damaged_cache_names_the_directory_to_delete() {
        let cache = Path::new("private");
        for e in [
            Error::Corrupt,
            Error::Storage("database disk image is malformed".into()),
            Error::Storage("file is not a database".into()),
        ] {
            let text = explain(cache, "index", e);
            assert!(
                text.contains(&cache.join(LOCAL).display().to_string()),
                "{text}"
            );
        }
        assert_eq!(
            explain(cache, "index", Error::Storage("disk full".into())),
            "index: disk full"
        );
    }
}
