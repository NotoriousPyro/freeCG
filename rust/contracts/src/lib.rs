// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! FreeCG v1. Readers are immutable and permanently bound to one View.
pub mod log;
pub mod search;
use std::sync::atomic::AtomicBool;

pub const VERSION: u32 = 1;
/// Version of the compact SQLite layout in `schema_versions`. The reference counts
/// up from 1, so an older freeCG and the reference both refuse this database.
pub const LAYOUT: i64 = 1001;
/// Bump when the native file set, projected graph semantics or SQLite layout change.
/// This also participates in the checkout key and CI file fingerprint.
pub const NATIVE_SCOPE: &str = "native-source-v74";
/// The same rules, but a file with errors keeps what could be recovered.
pub const RECOVERY_SCOPE: &str = "local-recovery-source-v74";
pub type Id = String;

/// What was begun last by any thread, as `phase` tells it.
static STEP: std::sync::Mutex<Option<&'static str>> = std::sync::Mutex::new(None);

/// The step that this process is at, if it works on an index.
pub fn step() -> Option<&'static str> {
    STEP.lock().ok().and_then(|step| *step)
}

/// Name the step that starts now in the log, and on standard error if FREECG_PHASES is set.
/// `baseline/large_project.py` measures the memory of each.
pub fn phase(name: &'static str) {
    if let Ok(mut step) = STEP.lock() {
        *step = Some(name);
    }
    static WANTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *WANTED.get_or_init(|| std::env::var_os("FREECG_PHASES").is_some()) {
        eprintln!("phase {name}");
    }
    log::note(name, &[]);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct View {
    pub repository: String,
    pub generation: u64,
}
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Error {
    WrongView,
    Unsupported,
    Corrupt,
    Cancelled,
    Conflict,
    Storage(String),
}
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    pub id: Id,
    pub kind: String,
    pub name: String,
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// Remaining v1 node fields as a JSON object, without updated_at.
    pub attributes: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Edge {
    pub source: Id,
    pub target: Id,
    pub kind: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub metadata: Option<String>,
    pub provenance: Option<String>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Incoming,
    Outgoing,
}
impl Direction {
    pub fn endpoints(self, e: &Edge) -> (&str, &str) {
        match self {
            Self::Incoming => (&e.target, &e.source),
            Self::Outgoing => (&e.source, &e.target),
        }
    }
    pub fn sort(self, edges: &mut [Edge]) {
        edges.sort_by(|a, b| {
            fn key(s: &str) -> std::str::EncodeUtf16<'_> {
                s.encode_utf16()
            }
            key(&a.kind)
                .cmp(key(&b.kind))
                .then_with(|| key(self.endpoints(a).1).cmp(key(self.endpoints(b).1)))
                .then_with(|| {
                    (a.line, a.column, &a.metadata, &a.provenance).cmp(&(
                        b.line,
                        b.column,
                        &b.metadata,
                        &b.provenance,
                    ))
                })
        });
    }
}
/// One slot per input, including repeated and absent IDs.
pub trait Reader: Send + Sync {
    fn view(&self) -> &View;
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>>;
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>>;
}
impl<R: Reader + ?Sized> Reader for &R {
    fn view(&self) -> &View {
        (**self).view()
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        (**self).nodes(ids, cancel)
    }
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        (**self).edges(ids, direction, cancel)
    }
}
pub trait Store {
    fn open(&self, view: &View) -> Result<Box<dyn Reader>>;
    /// Compare-and-swap a validated staged generation into visibility.
    fn publish(&self, staged: &View, expected: Option<u64>) -> Result<()>;
}
pub trait Snapshots {
    fn build_and_publish(&self, source: &dyn Reader, ids: &[Id]) -> Result<()>;
    fn open(&self, view: &View) -> Result<Box<dyn Reader>>;
}
pub trait Search {
    fn search(&self, view: &View, query: &str, limit: usize) -> Result<Vec<(Id, f64)>>;
}
pub trait Cache {
    fn get(&self, view: &View, key: &[u8]) -> Result<Option<Vec<u8>>>;
    fn apply(&self, view: &View, changes: &[(Vec<u8>, Option<Vec<u8>>)]) -> Result<()>;
}

/// Never allow a derived reader to change the caller's pinned view.
pub fn adjacency(
    base: &dyn Reader,
    fast: Option<&dyn Reader>,
    ids: &[Id],
    direction: Direction,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<Edge>>> {
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(Error::Cancelled);
    }
    if let Some(reader) = fast.filter(|r| r.view() == base.view()) {
        match reader.edges(ids, direction, cancel) {
            Ok(rows) if rows.len() == ids.len() => return Ok(rows),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            _ => {}
        }
    }
    base.edges(ids, direction, cancel)
}

#[cfg(test)]
mod tests {
    #[test]
    fn both_scopes_have_the_same_version() {
        let version = |scope: &'static str| scope.rsplit_once("-v").unwrap().1;
        assert_eq!(version(super::NATIVE_SCOPE), version(super::RECOVERY_SCOPE));
    }
}
