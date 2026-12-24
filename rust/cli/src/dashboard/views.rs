// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Opened versions of repositories. A few stay open. Indexing runs in the
//! background, one version at a time, since a large one needs much memory.
use super::{http::Reply, open_disk, team::Team};
use crate::workspace::{Committed, Workspace};
use freecg_overlay::catalog::Catalog;
use freecg_sync::client::Server;
use freecg_worktrees::{extraction_key, inventory};
use serde_json::json;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex, MutexGuard, TryLockError},
    thread,
    time::Instant,
};

const OPEN: usize = 6;

pub enum View {
    /// A checkout with its uncommitted changes.
    Disk(Box<Workspace>),
    Commit(Box<Committed>),
    Team(Box<Team>),
}

pub enum Target {
    Disk(PathBuf),
    Commit(PathBuf, String),
    /// The server, name and generation.
    Team(Server, String, u64),
}

enum State {
    Indexing,
    Ready(Arc<Mutex<View>>),
    Failed(String),
}

struct Slot {
    /// When it was requested or last used.
    used: Instant,
    state: State,
}

pub struct Views {
    cache: PathBuf,
    slots: Mutex<HashMap<String, Slot>>,
    building: Mutex<()>,
}

/// A panic in one request must not stop the others.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl View {
    pub fn catalog(&self) -> &Catalog {
        match self {
            Self::Disk(work) => &work.catalog,
            Self::Commit(commit) => &commit.catalog,
            Self::Team(team) => &team.catalog,
        }
    }

    pub fn source(&self, path: &str) -> Option<String> {
        match self {
            Self::Disk(work) => work.source(path),
            Self::Commit(commit) => commit.source(path),
            Self::Team(team) => team.source(path),
        }
    }

    /// Changes whenever the content does.
    fn stamp(&self) -> String {
        match self {
            Self::Disk(work) => {
                let snapshot = work.catalog.snapshot();
                // A build of Lean or other library jars change links without an edit. Their files have a mark.
                let built = (snapshot.files.iter())
                    .filter(|(_, digest)| inventory::content(digest) != digest.as_str())
                    .map(|(path, digest)| (path, Some(digest)));
                let edits: Vec<_> = (snapshot.changed.iter())
                    .map(|path| (path, snapshot.files.get(path)))
                    .chain(built)
                    .collect();
                extraction_key(&json!([work.head, work.project.settings(), edits]))
            }
            Self::Commit(_) | Self::Team(_) => String::new(),
        }
    }
}

impl Views {
    pub fn new(cache: PathBuf) -> Self {
        Self {
            cache,
            slots: Mutex::default(),
            building: Mutex::default(),
        }
    }

    pub fn get(&self, key: &str) -> Option<Arc<Mutex<View>>> {
        let mut slots = lock(&self.slots);
        let slot = slots.get_mut(key)?;
        slot.used = Instant::now();
        match &slot.state {
            State::Ready(view) => Some(view.clone()),
            _ => None,
        }
    }

    pub fn open(
        self: &Arc<Self>,
        key: &str,
        target: impl FnOnce() -> Result<Target, Reply>,
    ) -> Reply {
        if let Some(view) = self.get(key) {
            return self.current(key, &view);
        }
        {
            let mut slots = lock(&self.slots);
            match slots.get(key).map(|s| &s.state) {
                Some(State::Indexing) => {
                    let seconds = slots[key].used.elapsed().as_secs();
                    return Reply::json(json!({"state": "indexing", "seconds": seconds}));
                }
                // Reported once. The next request tries again.
                Some(State::Failed(message)) => {
                    let reply = Reply::error(500, message);
                    slots.remove(key);
                    return reply;
                }
                _ => {}
            }
        }
        let target = match target() {
            Ok(target) => target,
            Err(reply) => return reply,
        };
        {
            let mut slots = lock(&self.slots);
            // Another tab may have asked in the meantime.
            if !slots.contains_key(key) {
                slots.insert(
                    key.into(),
                    Slot {
                        used: Instant::now(),
                        state: State::Indexing,
                    },
                );
                let (views, key) = (self.clone(), key.to_owned());
                thread::spawn(move || views.build(&key, target));
            }
        }
        Reply::json(json!({"state": "indexing", "seconds": 0}))
    }

    /// Pick up edits, and tell the page whether anything changed.
    fn current(&self, key: &str, view: &Mutex<View>) -> Reply {
        let mut view = match view.try_lock() {
            Ok(view) => view,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            // Another request is using it. The next poll will find out.
            Err(TryLockError::WouldBlock) => return Reply::json(json!({"state": "busy"})),
        };
        if let View::Disk(work) = &mut *view {
            if let Err(message) = work.refresh(false, &AtomicBool::new(false)) {
                lock(&self.slots).remove(key);
                return Reply::error(500, &message);
            }
        }
        let snapshot = view.catalog().snapshot();
        Reply::json(json!({
            "state": "ready",
            "stamp": view.stamp(),
            "files": view.catalog().files().len(),
            "changed": snapshot.changed.len(),
        }))
    }

    fn build(&self, key: &str, target: Target) {
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _one = lock(&self.building);
            match &target {
                Target::Disk(path) => {
                    open_disk(&self.cache, path).map(|work| View::Disk(Box::new(work)))
                }
                Target::Commit(repo, commit) => {
                    Committed::open(&self.cache, repo, commit, &AtomicBool::new(false))
                        .map(|commit| View::Commit(Box::new(commit)))
                }
                Target::Team(server, name, generation) => {
                    Team::open(&self.cache, server, name, *generation)
                        .map(|team| View::Team(Box::new(team)))
                }
            }
        }))
        .unwrap_or_else(|_| Err("indexing failed unexpectedly".into()));
        let mut slots = lock(&self.slots);
        let state = match built {
            Ok(view) => State::Ready(Arc::new(Mutex::new(view))),
            Err(message) => State::Failed(message),
        };
        let used = Instant::now();
        slots.insert(key.into(), Slot { used, state });
        while (slots.values())
            .filter(|s| matches!(s.state, State::Ready(_)))
            .count()
            > OPEN
        {
            let oldest = (slots.iter())
                .filter(|(_, s)| matches!(s.state, State::Ready(_)))
                .min_by_key(|(_, s)| s.used)
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { break };
            slots.remove(&oldest);
        }
    }
}
