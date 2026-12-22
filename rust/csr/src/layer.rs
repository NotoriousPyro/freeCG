// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Adjacency from a snapshot when it is ready, from the pinned store otherwise.
use crate::Csr;
use freecg_contracts::{adjacency, Direction, Edge, Error, Id, Node, Reader, Result, View};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
    process,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

struct Ready {
    csr: Csr,
    loaded: bool,
    took: Duration,
}

pub struct Layer<R> {
    base: Arc<R>,
    snapshot: OnceLock<std::result::Result<Ready, String>>,
    fast: AtomicU64,
    direct: AtomicU64,
}

/// What served the edge reads so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Usage {
    /// "building", "loaded", "built" or "failed".
    pub state: &'static str,
    pub reason: Option<String>,
    pub took: Option<Duration>,
    /// Batches of edge reads answered by the snapshot and by the store.
    pub fast: u64,
    pub direct: u64,
}

impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "csr, snapshot {}", self.state)?;
        if let Some(took) = self.took {
            write!(f, " in {} ms", took.as_millis())?;
        }
        if let Some(reason) = &self.reason {
            write!(f, " ({reason})")?;
        }
        write!(
            f,
            "; {} reads from it, {} from the store",
            self.fast, self.direct
        )
    }
}

impl<R: Reader + Send + Sync + 'static> Layer<R> {
    /// Load the snapshot at `path`, or build and save it. Without a path it is
    /// only kept in memory. Without `wait` this
    /// happens on another thread and reads use the store until it is done.
    pub fn start(
        base: Arc<R>,
        path: Option<PathBuf>,
        ids: impl FnOnce(&R, &AtomicBool) -> Result<Vec<Id>> + Send + 'static,
        wait: bool,
    ) -> Arc<Self> {
        let layer = Arc::new(Self {
            base,
            snapshot: OnceLock::new(),
            fast: AtomicU64::new(0),
            direct: AtomicU64::new(0),
        });
        let work = {
            let layer = layer.clone();
            move || {
                let ready =
                    prepare(&*layer.base, path.as_deref(), ids).map_err(|e| format!("{e:?}"));
                let _ = layer.snapshot.set(ready);
            }
        };
        if wait {
            work();
        } else {
            thread::spawn(work);
        }
        layer
    }
}

fn prepare<R: Reader>(
    base: &R,
    path: Option<&Path>,
    ids: impl FnOnce(&R, &AtomicBool) -> Result<Vec<Id>>,
) -> Result<Ready> {
    let start = Instant::now();
    if let Some(Ok(csr)) = path.map(|path| Csr::load(path, base.view())) {
        return Ok(Ready {
            csr,
            loaded: true,
            took: start.elapsed(),
        });
    }
    let cancel = AtomicBool::new(false);
    let csr = Csr::build(base, &ids(base, &cancel)?, &cancel)?;
    if let Some(path) = path {
        store(&csr, path);
    }
    Ok(Ready {
        csr,
        loaded: false,
        took: start.elapsed(),
    })
}

fn store(csr: &Csr, path: &Path) {
    // The snapshot in memory is complete, so failing to save it only costs a
    // rebuild next time.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let staged = path.with_extension(format!(
        "{}-{}.tmp",
        process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if csr
        .save(&staged)
        .and_then(|()| fs::rename(&staged, path).map_err(|e| Error::Storage(e.to_string())))
        .is_err()
    {
        let _ = fs::remove_file(&staged);
    }
}

impl<R> Layer<R> {
    /// The store, for a read that the caller sends there itself.
    pub fn store(&self) -> &R {
        self.direct.fetch_add(1, Ordering::Relaxed);
        &self.base
    }

    pub fn usage(&self) -> Usage {
        let (state, reason, took) = match self.snapshot.get() {
            None => ("building", None, None),
            Some(Ok(r)) if r.loaded => ("loaded", None, Some(r.took)),
            Some(Ok(r)) => ("built", None, Some(r.took)),
            Some(Err(e)) => ("failed", Some(e.clone()), None),
        };
        Usage {
            state,
            reason,
            took,
            fast: self.fast.load(Ordering::Relaxed),
            direct: self.direct.load(Ordering::Relaxed),
        }
    }
}

/// Counts the reads that reach the store.
struct Counted<'a, R>(&'a R, &'a AtomicU64);

impl<R: Reader> Reader for Counted<'_, R> {
    fn view(&self) -> &View {
        self.0.view()
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.0.nodes(ids, cancel)
    }
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.edges(ids, direction, cancel)
    }
}

impl<R: Reader> Reader for Layer<R> {
    fn view(&self) -> &View {
        self.base.view()
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.base.nodes(ids, cancel)
    }
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        let fast = match self.snapshot.get() {
            Some(Ok(ready)) => Some(Counted(&ready.csr, &self.fast)),
            _ => None,
        };
        adjacency(
            &Counted(&*self.base, &self.direct),
            fast.as_ref().map(|r| r as &dyn Reader),
            ids,
            direction,
            cancel,
        )
    }
}
