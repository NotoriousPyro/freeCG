// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! One local checkout, kept current between queries.
use crate::cache;
#[cfg(windows)]
use crate::watch::Watch;
use freecg_contracts::Error;
use freecg_overlay::{
    catalog::Catalog,
    checkout::{bootstrap_with, committed, config, Checkout, Extractor},
};
use freecg_worktrees::{
    discover,
    inventory::{self, Project},
    refs, GitIdentity, Status,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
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
    #[cfg(windows)]
    watch: Option<Watch>,
}

fn explain(step: &str, e: Error) -> String {
    match e {
        Error::Cancelled => "cancelled".into(),
        Error::Conflict => format!("{step}: files kept changing while they were read"),
        Error::WrongView => format!("{step}: the Git checkout moved or changed"),
        Error::Unsupported => format!("{step}: nothing here can be indexed"),
        Error::Corrupt => format!("{step}: inconsistent data"),
        Error::Storage(detail) => format!("{step}: {detail}"),
    }
}

/// Run a build with a private path for its database.
fn staged<T>(
    cache: &Path,
    build: impl FnOnce(&Path) -> freecg_contracts::Result<T>,
) -> Result<T, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let scratch = cache.join(format!(
        "freecg-build-{}-{}",
        process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&scratch).map_err(|e| format!("scratch: {e}"))?;
    let built = build(&scratch.join("base.db"));
    fs::remove_dir_all(&scratch).map_err(|e| format!("scratch cleanup: {e}"))?;
    built.map_err(|e| explain("index", e))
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
        let fail = |e| explain("Git commit", e);
        let at = |config: &Value| discover(repo, config).and_then(|git| git.at(commit));
        let project = Project::committed(&at(&Value::Null).map_err(fail)?).map_err(fail)?;
        let config = config(&extractor, &project);
        let git = at(&config).map_err(fail)?;
        let root = cache::child(cache, "freecg-local-v1", true)?;
        let snapshot = staged(cache, |backup| {
            committed(&root, &git, backup, &config, cancel, &extractor, &project)
        })?;
        // Only the project's own name is taken from disk. It adjusts ranking.
        let catalog = Catalog::new(snapshot, &git.checkout_root, cancel)
            .map_err(|e| explain("catalog", e))?;
        Ok(Self { git, catalog })
    }

    /// Text of an indexed file, with line endings normalized to LF.
    pub fn source(&self, path: &str) -> Option<String> {
        let expected = self.catalog.snapshot().files.get(path)?;
        let raw = refs::blob(&self.git, path).ok()??;
        let bytes = inventory::matching(raw, expected)?;
        Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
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
        let fail = |e| explain("Git checkout", e);
        let root = discover(repo, &Value::Null).map_err(fail)?.checkout_root;
        let project = Project::load(&root);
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
        let root = cache::child(cache, "freecg-local-v1", true)?;
        let (_pin, base_parsed) = staged(cache, |backup| {
            bootstrap_with(
                &root,
                &git.checkout_root,
                backup,
                &config,
                cancel,
                &extractor,
                &project,
            )
        })?;
        let checkout = Checkout::open(&root, &git.checkout_root, &git.checkout_root, &config)
            .and_then(|c| c.with_project(extractor, project.clone()))
            .map_err(|e| explain("open", e))?;
        let checkout = match traversal {
            Traversal::Direct => checkout,
            Traversal::Csr => checkout.with_csr(false),
            Traversal::CsrWait => checkout.with_csr(true),
        };
        let catalog = current(&checkout, &git.checkout_root, cancel)?;
        cache::summarize(cache, &git, &git.head, &catalog);
        Ok(Self {
            cache: cache.into(),
            traversal,
            checkout,
            head: git.head,
            root: git.checkout_root,
            base_parsed,
            catalog,
            project,
            #[cfg(windows)]
            watch,
        })
    }

    /// Bring the view up to date with the files on disk and with HEAD. `force`
    /// scans even if the file watcher saw no change.
    pub fn refresh(&mut self, force: bool, cancel: &AtomicBool) -> Result<(), String> {
        if Project::load(&self.root) != self.project {
            *self = Self::open(&self.cache, &self.root, self.traversal, cancel)?;
            return Ok(());
        }
        #[cfg(windows)]
        if let Some(watch) = &mut self.watch {
            let git = discover(&self.root, &Value::Null).map_err(|e| explain("Git checkout", e))?;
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

    fn scan(&mut self, cancel: &AtomicBool) -> Result<(), String> {
        let changed = match self.checkout.refresh(self.catalog.snapshot(), cancel) {
            Ok(None) => return Ok(()),
            Ok(Some(snapshot)) => Ok(Some(snapshot)),
            // An editor saved a file during the scan.
            Err(Error::Conflict) => Ok(None),
            Err(e) => Err(e),
        };
        match changed {
            Ok(snapshot) => {
                self.catalog = match snapshot {
                    Some(snapshot) => Catalog::new(snapshot, &self.root, cancel)
                        .map_err(|e| explain("catalog", e))?,
                    None => current(&self.checkout, &self.root, cancel)?,
                };
                if let Ok(git) = discover(&self.root, &Value::Null) {
                    cache::summarize(&self.cache, &git, &self.head, &self.catalog);
                }
                Ok(())
            }
            // HEAD moved, so a different baseline applies.
            Err(Error::WrongView) => {
                *self = Self::open(&self.cache, &self.root, self.traversal, cancel)?;
                Ok(())
            }
            Err(e) => Err(explain("sync", e)),
        }
    }

    /// Text of an indexed file, or `None` if it changed after this view was
    /// made. Line endings are normalized to LF.
    pub fn source(&self, path: &str) -> Option<String> {
        let expected = self.catalog.snapshot().files.get(path)?;
        let raw = fs::read(self.root.join(path)).ok()?;
        let bytes = inventory::matching(raw, expected)?;
        Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
    }
}

/// An editor can save a file during the scan. Try again before giving up.
fn current(checkout: &Checkout, root: &Path, cancel: &AtomicBool) -> Result<Catalog, String> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        match checkout.sync(cancel) {
            Err(Error::Conflict) if attempts < 4 => {}
            Err(e) => return Err(explain("sync", e)),
            Ok(snapshot) => {
                return Catalog::new(snapshot, root, cancel).map_err(|e| explain("catalog", e))
            }
        }
    }
}
