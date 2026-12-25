// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Projects that a server keeps open. Another thread opens one or brings it up to date,
//! so that a request can stop to wait and the next one finds more done.
use crate::workspace::{Traversal, Workspace};
use freecg_contracts::log::note;
use freecg_overlay::checkout::early;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver, RecvTimeoutError},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const MAX_OPEN: usize = 8;
/// Without a request for so long, projects give memory back.
const IDLE: Duration = Duration::from_secs(300);
pub const STACK: usize = 64 * 1024 * 1024;
/// How often a waiting request looks whether it was cancelled.
const LOOK: Duration = Duration::from_millis(20);

/// A project that a thread opens or brings up to date.
pub struct Opening {
    root: PathBuf,
    thread: JoinHandle<()>,
    /// Nothing if no request waited for work that began with the session.
    done: Receiver<Result<Option<Workspace>, String>>,
    stop: Arc<AtomicBool>,
    asked: Arc<AtomicBool>,
    began: Instant,
}

impl Opening {
    pub fn start(
        root: PathBuf,
        asked: bool,
        work: impl FnOnce(&AtomicBool) -> Result<Workspace, String> + Send + 'static,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(AtomicBool::new(asked));
        let (send, done) = channel();
        let (flag, wanted) = (stop.clone(), asked.clone());
        let thread = thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || {
                let found = work(&flag);
                // A session that never asks keeps the index on disk only.
                let _ = send.send(found.map(|w| wanted.load(Ordering::Relaxed).then_some(w)));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            thread,
            done,
            stop,
            asked,
            began: Instant::now(),
        })
    }
}

pub struct Projects {
    /// The longest wait of a request.
    pub patience: Duration,
    /// How long to wait if names of symbols are enough and can be read.
    pub names: Option<Duration>,
    /// One at a time, since two large projects may not fit into memory.
    pub opening: Option<Opening>,
    /// Goes on while a project that is open already answers.
    other: Option<Opening>,
    cache: PathBuf,
    traversal: Traversal,
    /// Most recently used last.
    open: Vec<(PathBuf, Workspace)>,
}

impl Projects {
    pub fn new(cache: PathBuf, traversal: Traversal, patience: Duration) -> Self {
        Self {
            patience,
            names: None,
            opening: None,
            other: None,
            cache,
            traversal,
            open: Vec::new(),
        }
    }

    /// The next request of a server, or `None` after the last one.
    pub fn next<T>(&mut self, queue: &Receiver<T>) -> Option<T> {
        match queue.recv_timeout(IDLE) {
            Ok(request) => Some(request),
            Err(RecvTimeoutError::Disconnected) => None,
            Err(RecvTimeoutError::Timeout) => {
                for (_, workspace) in &mut self.open {
                    workspace.rest();
                }
                crate::give_memory_back();
                note("idle, gave memory back", &[]);
                queue.recv().ok()
            }
        }
    }

    /// The project of the last request.
    pub fn last(&self) -> Option<&Workspace> {
        self.open.last().map(|(_, workspace)| workspace)
    }

    /// Whether a project is open or being opened.
    pub fn busy(&self) -> bool {
        self.opening.is_some() || !self.open.is_empty()
    }

    /// Begin before a request asks for the project. Without `keep`, the index stays on
    /// disk only if none does until it is done.
    pub fn prepare(&mut self, root: PathBuf, keep: bool) {
        if self.opening.is_none() {
            self.opening = self.start(root, false, keep).ok();
        }
    }

    /// Let running work clean up.
    pub fn stop(&mut self) {
        for opening in [self.opening.take(), self.other.take()]
            .into_iter()
            .flatten()
        {
            opening.stop.store(true, Ordering::Relaxed);
            let _ = opening.thread.join();
        }
    }

    /// As `bring`. A project that is open does not wait for the index of another one.
    pub fn workspace(
        &mut self,
        root: &Path,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let known = self.open.iter().any(|(path, _)| path == root);
        if known && self.other.is_none() && self.opening.as_ref().is_some_and(|o| o.root != root) {
            self.other = self.opening.take();
        }
        let found = self.bring(root, force, cancel);
        if self.opening.is_none() {
            self.opening = self.other.take();
        }
        found
    }

    /// Put the current workspace of a checkout last in `open`, or tell the client to
    /// come back.
    fn bring(
        &mut self,
        root: &Path,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<String>, String> {
        let asked = Instant::now();
        loop {
            let opening = match self.opening.take() {
                Some(opening) => opening,
                None => self.start(root.into(), force, true)?,
            };
            opening.asked.store(true, Ordering::Relaxed);
            let found = loop {
                match opening.done.recv_timeout(LOOK) {
                    Err(RecvTimeoutError::Timeout) => {}
                    Ok(found) => break found,
                    Err(RecvTimeoutError::Disconnected) => {
                        let _ = opening.thread.join();
                        return Err("indexing stopped unexpectedly".into());
                    }
                }
                let cancelled = cancel.load(Ordering::Relaxed);
                let names = self.names.is_some_and(|names| {
                    asked.elapsed() >= names && opening.root == root && early::ready(root)
                });
                if cancelled || names || asked.elapsed() >= self.patience {
                    note("still indexing, told the client to come back", &[]);
                    let wait = waiting(&opening);
                    self.opening = Some(opening);
                    return match cancelled {
                        true => Err("cancelled".into()),
                        false => Ok(Some(wait)),
                    };
                }
            };
            let wanted = opening.root == root;
            match found {
                Ok(None) => continue,
                Ok(Some(workspace)) => {
                    if self.open.len() == MAX_OPEN {
                        self.open.remove(0);
                    }
                    self.open.push((opening.root, workspace));
                }
                // The error of another project tells this client nothing.
                Err(e) if wanted => return Err(e),
                Err(_) => {}
            }
            // One that an earlier request began can have missed a later edit.
            if wanted && opening.began >= asked {
                return Ok(None);
            }
        }
    }

    fn start(&mut self, root: PathBuf, force: bool, asked: bool) -> Result<Opening, String> {
        let known = self.open.iter().position(|(path, _)| *path == root);
        // A failed refresh drops the entry, so the next call starts clean.
        let known = known.map(|i| self.open.remove(i).1);
        let (cache, path, traversal) = (self.cache.clone(), root.clone(), self.traversal);
        Opening::start(root, asked, move |stop| match known {
            Some(mut workspace) => workspace.refresh(force, stop).map(|()| workspace),
            None => Workspace::open(&cache, &path, traversal, stop),
        })
    }
}

fn waiting(opening: &Opening) -> String {
    let root = opening.root.display().to_string();
    format!(
        "No answer yet: freeCG is still indexing {}, for {} seconds so far. It goes on in the \
         background, so do not wait for it. Work on something else or search the files \
         directly, and call this tool again in a minute.",
        root.trim_start_matches(r"\\?\"),
        opening.began.elapsed().as_secs()
    )
}
