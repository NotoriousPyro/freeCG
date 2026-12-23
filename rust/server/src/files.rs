// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Published graphs in one directory, without a database server.
//!
//! Each generation is one SQLite file that never changes after it was
//! published. `catalog.sqlite` says which one is visible. So a publication
//! writes a file beside the others and then changes one row, readers never wait
//! for it, and a copy of the directory is a backup. The rules are those of the
//! PostgreSQL schema: numbers are used once, the caller names the generation
//! that it replaces, and a deleted one stays spent.
use freecg_contracts::{
    Direction, Edge, Error, Id, Node, Reader, Result, Search, View, LAYOUT, NATIVE_SCOPE,
    RECOVERY_SCOPE,
};
use freecg_postgres::GraphFile;
use freecg_sqlite::SqliteReader;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc, Mutex, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const CATALOG: &str = "catalog.sqlite";
/// Version of the catalog, in `user_version`.
const VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE publications(
    repository TEXT PRIMARY KEY,
    visible INTEGER NOT NULL,
    published_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE generations(
    repository TEXT NOT NULL,
    generation INTEGER NOT NULL,
    state TEXT NOT NULL CHECK(state IN ('published','rolled_back','deleted')),
    expected INTEGER NOT NULL,
    git_commit TEXT NOT NULL,
    scope TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    PRIMARY KEY(repository, generation)
) WITHOUT ROWID;
";
/// How long a change waits for another one, for example for a backup.
const PATIENCE: Duration = Duration::from_secs(60);
/// Generations whose files stay open, most recently used last.
const KEPT: usize = 8;

fn storage(e: impl std::fmt::Display) -> Error {
    Error::Storage(e.to_string())
}

fn number(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::WrongView)
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

/// SQLite counts its memory under one lock for the whole process, which makes
/// searches on several threads wait for each other. Nothing reads the count.
fn stop_counting_memory() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: the option takes one integer. After the first connection of
        // the process SQLite refuses it, which changes nothing.
        unsafe {
            rusqlite::ffi::sqlite3_config(rusqlite::ffi::SQLITE_CONFIG_MEMSTATUS, 0);
        }
    });
}

/// One pinned generation. Clones share its open files. Each request takes one,
/// so requests do not wait for each other.
#[derive(Clone)]
pub struct FileReader {
    view: View,
    published: i64,
    path: Arc<PathBuf>,
    idle: Arc<Mutex<Vec<SqliteReader>>>,
}

impl FileReader {
    fn with<T>(&self, run: impl FnOnce(&SqliteReader) -> Result<T>) -> Result<T> {
        let idle = || self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let taken = idle().pop();
        let reader = match taken {
            Some(reader) => reader,
            None => SqliteReader::open(&*self.path, self.view.clone())?,
        };
        let result = run(&reader);
        idle().push(reader);
        result
    }

    pub fn published(&self) -> i64 {
        self.published
    }

    pub fn ids(&self, cancel: &AtomicBool) -> Result<Vec<Id>> {
        self.with(|r| r.ids(cancel))
    }

    pub fn source_hash(&self, path: &str) -> Result<Option<String>> {
        let sql = "SELECT content_hash FROM files WHERE path=?";
        self.with(|r| r.query(|db| db.query_row(sql, [path], |r| r.get(0)).optional()))
    }

    pub fn graph_files(&self) -> Result<Vec<GraphFile>> {
        let sql = "SELECT path,content_hash,language,size,scip_doc_hash FROM files ORDER BY path";
        self.with(|r| {
            r.query(|db| {
                let mut query = db.prepare(sql)?;
                let rows = query.query_map([], |r| {
                    Ok(GraphFile {
                        path: r.get(0)?,
                        content_hash: r.get(1)?,
                        language: r.get(2)?,
                        size: r.get(3)?,
                        scip_doc_hash: r.get(4)?,
                    })
                })?;
                rows.collect()
            })
        })
    }

    pub fn bounded_edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
        limit: usize,
    ) -> Result<Vec<Vec<Edge>>> {
        self.with(|r| r.bounded_edges(ids, direction, cancel, limit))
    }
}

impl Reader for FileReader {
    fn view(&self) -> &View {
        &self.view
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        self.with(|r| r.nodes(ids, cancel))
    }
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        self.with(|r| r.edges(ids, direction, cancel))
    }
}

impl Search for FileReader {
    fn search(&self, view: &View, query: &str, limit: usize) -> Result<Vec<(Id, f64)>> {
        self.with(|r| r.search(view, query, limit))
    }
}

/// One line of `freecg-server status`.
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Generation {
    pub repository: String,
    pub generation: u64,
    pub state: String,
    pub visible: bool,
    pub commit: String,
    pub bytes: u64,
    pub published: i64,
}

#[derive(Clone)]
pub struct FileStore {
    root: Arc<PathBuf>,
    /// Only for reading.
    catalog: Arc<Mutex<Connection>>,
    open: Arc<Mutex<Vec<FileReader>>>,
}

impl FileStore {
    /// Open the directory, and create the catalog if there is none.
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        stop_counting_memory();
        let root = root.as_ref();
        if !root.is_absolute() || !root.is_dir() {
            return Err(storage("the store is not an existing absolute directory"));
        }
        // SQLite cannot lock files reliably over a network.
        if root.to_string_lossy().starts_with(r"\\") && !root.starts_with(r"\\?\") {
            return Err(storage("the store has to be on a local disk"));
        }
        if !root.join(CATALOG).exists() {
            Self::change(root)?;
        }
        let catalog = Connection::open_with_flags(
            root.join(CATALOG),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(storage)?;
        catalog
            .busy_timeout(Duration::from_secs(2))
            .map_err(storage)?;
        let version: i64 = catalog
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(storage)?;
        if version != VERSION {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            root: Arc::new(root.to_owned()),
            catalog: Arc::new(Mutex::new(catalog)),
            open: Arc::default(),
        })
    }

    /// A connection that can change the catalog.
    fn change(root: &Path) -> Result<Connection> {
        let mut db = Connection::open(root.join(CATALOG)).map_err(storage)?;
        db.busy_timeout(PATIENCE).map_err(storage)?;
        // A commit has to outlast a power cut.
        db.execute_batch("PRAGMA synchronous=FULL")
            .map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let version: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(storage)?;
        match version {
            0 => {
                tx.execute_batch(SCHEMA).map_err(storage)?;
                tx.pragma_update(None, "user_version", VERSION)
                    .map_err(storage)?;
            }
            VERSION => {}
            _ => return Err(Error::Unsupported),
        }
        tx.commit().map_err(storage)?;
        Ok(db)
    }

    fn read<T>(&self, run: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let db = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        run(&db).map_err(storage)
    }

    /// Repository names are not file names.
    fn folder(&self, repository: &str) -> PathBuf {
        let name = format!("{:x}", Sha256::digest(repository.as_bytes()));
        self.root.join(&name[..32])
    }

    fn file(&self, repository: &str, generation: u64) -> PathBuf {
        self.folder(repository).join(format!("{generation}.sqlite"))
    }

    pub fn discover(&self, allowed: &[String]) -> Result<Vec<(View, i64)>> {
        let list = serde_json::to_string(allowed).map_err(storage)?;
        let sql = "SELECT repository,visible,published_at FROM publications
            WHERE repository IN (SELECT value FROM json_each(?)) ORDER BY repository";
        self.read(|db| {
            let mut query = db.prepare_cached(sql)?;
            let rows = query.query_map([list], |r| {
                Ok((
                    View {
                        repository: r.get(0)?,
                        generation: r.get(1)?,
                    },
                    r.get(2)?,
                ))
            })?;
            rows.collect()
        })
    }

    /// Only the visible generation can be opened.
    pub fn pin(&self, view: View) -> Result<FileReader> {
        let sql = "SELECT published_at FROM publications WHERE repository=? AND visible=?";
        let at = number(view.generation)?;
        let published: Option<i64> = self.read(|db| {
            let mut query = db.prepare_cached(sql)?;
            query
                .query_row(params![view.repository, at], |r| r.get(0))
                .optional()
        })?;
        let published = published.ok_or(Error::WrongView)?;
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let known = open
            .iter()
            .position(|r| r.view == view && r.published == published);
        let reader = match known {
            Some(at) => open.remove(at),
            None => FileReader {
                path: Arc::new(self.file(&view.repository, view.generation)),
                view,
                published,
                idle: Arc::default(),
            },
        };
        // Close files that nobody can ask for, so that they can be deleted.
        open.retain(|r| r.view.repository != reader.view.repository);
        open.push(reader.clone());
        let extra = open.len().saturating_sub(KEPT);
        open.drain(..extra);
        Ok(reader)
    }

    /// Publish a finished index of this commit. `expected` is the visible
    /// generation, 0 for none. Returns true if it was there already.
    pub fn publish(
        &self,
        index: &Path,
        view: &View,
        expected: u64,
        commit: &str,
        authorized: impl Fn() -> bool,
    ) -> Result<bool> {
        let generation = number(view.generation)?;
        if view.repository.is_empty() || view.generation <= expected || !authorized() {
            return Err(Error::WrongView);
        }
        let scope = scope(index, commit)?;
        let repository = &view.repository;
        let mut db = Self::change(&self.root)?;
        let visible = |db: &Connection| -> Result<Option<i64>> {
            db.query_row(
                "SELECT visible FROM publications WHERE repository=?",
                [repository],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)
        };
        if visible(&db)? == Some(generation) {
            return self.replay(&db, index, view, expected, commit, scope);
        }
        // Copy before taking the lock. Many publishers can do this at once.
        let folder = self.folder(repository);
        fs::create_dir_all(&folder).map_err(storage)?;
        let part = Part(folder.join(format!("{generation}.{}.part", std::process::id())));
        let (size, sha256) = copy(index, &part.0).map_err(storage)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let last: Option<i64> = tx
            .query_row(
                "SELECT max(generation) FROM generations WHERE repository=?",
                [repository],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if visible(&tx)?.unwrap_or(0) != number(expected)?
            || last.is_some_and(|last| last >= generation)
        {
            return Err(Error::Conflict);
        }
        tx.execute(
            "INSERT INTO generations VALUES(?,?,'published',?,?,?,?,?,?)",
            params![
                repository,
                generation,
                number(expected)?,
                commit,
                scope,
                number(size)?,
                sha256,
                now()
            ],
        )
        .map_err(storage)?;
        show(&tx, repository, generation)?;
        // A file without a row is what a crash before the commit leaves. The
        // number is still free then, so the next publication replaces it.
        fs::rename(&part.0, self.file(repository, view.generation)).map_err(storage)?;
        sync_folder(&folder).map_err(storage)?;
        if !authorized() {
            return Err(Error::WrongView);
        }
        tx.commit().map_err(storage)?;
        Ok(false)
    }

    /// The same job again. It is only a success if the graph is the same too.
    fn replay(
        &self,
        db: &Connection,
        index: &Path,
        view: &View,
        expected: u64,
        commit: &str,
        scope: &str,
    ) -> Result<bool> {
        let same: bool = db
            .query_row(
                "SELECT expected=?3 AND git_commit=?4 AND scope=?5 FROM generations
                 WHERE repository=?1 AND generation=?2",
                params![
                    view.repository,
                    number(view.generation)?,
                    number(expected)?,
                    commit,
                    scope
                ],
                |r| r.get(0),
            )
            .map_err(storage)?;
        let published = self.file(&view.repository, view.generation);
        if same && content(index)? == content(&published)? {
            Ok(true)
        } else {
            Err(Error::Conflict)
        }
    }

    pub fn status(&self) -> Result<Vec<Generation>> {
        self.read(|db| {
            let mut query = db.prepare(
                "SELECT g.repository,g.generation,g.state,coalesce(p.visible=g.generation,0),
                    g.git_commit,g.size,g.published_at
                 FROM generations g LEFT JOIN publications p USING(repository) ORDER BY 1,2",
            )?;
            let rows = query.query_map([], |r| {
                Ok(Generation {
                    repository: r.get(0)?,
                    generation: r.get(1)?,
                    state: r.get(2)?,
                    visible: r.get(3)?,
                    commit: r.get(4)?,
                    bytes: r.get(5)?,
                    published: r.get(6)?,
                })
            })?;
            rows.collect()
        })
    }

    /// Make an older generation visible again. The bad number stays spent.
    pub fn rollback(&self, repository: &str, bad: u64, good: u64) -> Result<()> {
        let (bad, good) = (number(bad)?, number(good)?);
        let mut db = Self::change(&self.root)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let ready: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM publications WHERE repository=?1 AND visible=?2)
                 AND EXISTS(SELECT 1 FROM generations
                    WHERE repository=?1 AND generation=?3 AND state='published')",
                params![repository, bad, good],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !ready || bad == good || !self.file(repository, good as u64).is_file() {
            return Err(Error::Conflict);
        }
        tx.execute(
            "UPDATE generations SET state='rolled_back' WHERE repository=? AND generation=?",
            params![repository, bad],
        )
        .map_err(storage)?;
        show(&tx, repository, good)?;
        tx.commit().map_err(storage)
    }

    /// Delete one generation. The visible one stays, and the number is spent.
    pub fn delete(&self, repository: &str, generation: u64) -> Result<()> {
        let at = number(generation)?;
        let db = Self::change(&self.root)?;
        let changed = db
            .execute(
                "UPDATE generations SET state='deleted' WHERE repository=?1 AND generation=?2
                 AND state<>'deleted' AND NOT EXISTS(SELECT 1 FROM publications
                    WHERE repository=?1 AND visible=?2)",
                params![repository, at],
            )
            .map_err(storage)?;
        if changed == 0 {
            return Err(Error::Conflict);
        }
        self.sweep(&db, repository)
    }

    /// Keep the visible generation and the `keep - 1` published before it.
    /// Returns the deleted ones.
    pub fn prune(&self, repository: &str, keep: usize) -> Result<Vec<u64>> {
        if keep == 0 {
            return Err(Error::Unsupported);
        }
        let mut db = Self::change(&self.root)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let mut deleted: Vec<u64> = {
            let mut query = tx
                .prepare(
                    "UPDATE generations SET state='deleted' WHERE repository=?1
                     AND state<>'deleted' AND generation<(SELECT visible FROM publications
                        WHERE repository=?1)
                     AND generation NOT IN (SELECT generation FROM generations
                        WHERE repository=?1 AND state='published' AND generation<=
                            (SELECT visible FROM publications WHERE repository=?1)
                        ORDER BY generation DESC LIMIT ?2)
                     RETURNING generation",
                )
                .map_err(storage)?;
            let keep = i64::try_from(keep).unwrap_or(i64::MAX);
            let rows = query
                .query_map(params![repository, keep], |r| r.get(0))
                .map_err(storage)?;
            rows.collect::<rusqlite::Result<_>>().map_err(storage)?
        };
        tx.commit().map_err(storage)?;
        deleted.sort_unstable();
        self.sweep(&db, repository)?;
        Ok(deleted)
    }

    /// Remove the files of deleted generations. On Windows one that a server
    /// still has open stays, until the next deletion.
    fn sweep(&self, db: &Connection, repository: &str) -> Result<()> {
        let mut query = db
            .prepare("SELECT generation FROM generations WHERE repository=? AND state='deleted'")
            .map_err(storage)?;
        let rows = query
            .query_map([repository], |r| r.get::<_, u64>(0))
            .map_err(storage)?;
        for generation in rows {
            let _ = fs::remove_file(self.file(repository, generation.map_err(storage)?));
        }
        Ok(())
    }

    /// The file of a generation that is not deleted.
    pub fn index(&self, of: &Generation) -> PathBuf {
        self.file(&of.repository, of.generation)
    }

    /// Compare every file with what was published. Returns the damaged ones.
    pub fn check(&self) -> Result<Vec<(String, u64)>> {
        let mut damaged = Vec::new();
        for of in self.status()?.iter().filter(|g| g.state != "deleted") {
            let sha256: String = self.read(|db| {
                db.query_row(
                    "SELECT sha256 FROM generations WHERE repository=? AND generation=?",
                    params![of.repository, of.generation],
                    |r| r.get(0),
                )
            })?;
            if !hash(&self.index(of)).is_ok_and(|found| found == sha256) {
                damaged.push((of.repository.clone(), of.generation));
            }
        }
        Ok(damaged)
    }

    /// Copy the store to a new directory. Publications wait meanwhile, and
    /// questions do not.
    pub fn backup(&self, to: &Path) -> Result<()> {
        fs::create_dir(to).map_err(storage)?;
        let mut db = Self::change(&self.root)?;
        let _lock = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        for of in self.status()?.iter().filter(|g| g.state != "deleted") {
            let from = self.index(of);
            let place = to.join(from.strip_prefix(&*self.root).map_err(storage)?);
            fs::create_dir_all(place.parent().ok_or(Error::Corrupt)?).map_err(storage)?;
            copy(&from, &place).map_err(storage)?;
        }
        // Last, so that an interrupted backup is not taken for a store.
        copy(&self.root.join(CATALOG), &to.join(CATALOG)).map_err(storage)?;
        sync_folder(to).map_err(storage)
    }
}

/// Make a generation visible. The time also tells answers apart that a server
/// keeps, so it never repeats for a repository.
fn show(db: &Connection, repository: &str, generation: i64) -> Result<()> {
    db.execute(
        "INSERT INTO publications VALUES(?1,?2,?3) ON CONFLICT(repository) DO UPDATE
         SET visible=excluded.visible, published_at=max(excluded.published_at,published_at+1)",
        params![repository, generation, now()],
    )
    .map(drop)
    .map_err(storage)
}

/// The scope of a complete native index of this commit.
fn scope(index: &Path, commit: &str) -> Result<&'static str> {
    let db =
        Connection::open_with_flags(index, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
    let value = |key: &str| -> Result<Option<String>> {
        let sql = "SELECT value FROM project_metadata WHERE key=?";
        db.query_row(sql, [key], |r| r.get(0))
            .optional()
            .map_err(storage)
    };
    let layout: Option<i64> = db
        .query_row("SELECT max(version) FROM schema_versions", [], |r| r.get(0))
        .map_err(storage)?;
    let found = value("freecg_scope")?;
    [NATIVE_SCOPE, RECOVERY_SCOPE]
        .into_iter()
        .find(|scope| found.as_deref() == Some(scope))
        .filter(|_| layout == Some(LAYOUT))
        .filter(|_| value("freecg_commit").is_ok_and(|v| v.as_deref() == Some(commit)))
        .ok_or(Error::WrongView)
}

/// Equal for equal graphs. Two runs can store the same rows in other pages.
fn content(index: &Path) -> Result<String> {
    let db =
        Connection::open_with_flags(index, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(storage)?;
    let mut all = Sha256::new();
    for sql in [
        "SELECT path,content_hash,language,size,scip_doc_hash FROM files ORDER BY 1",
        "SELECT id,kind,name,qualified_name,file_path,start_line,start_column,end_line,end_column,
            signature,docstring,visibility,is_exported,return_type FROM nodes ORDER BY 1",
        "SELECT source,target,kind,line,col,metadata,provenance FROM edges ORDER BY 1,2,3,4,5,6,7",
    ] {
        let mut query = db.prepare(sql).map_err(storage)?;
        let count = query.column_count();
        let mut rows = query.query([]).map_err(storage)?;
        while let Some(row) = rows.next().map_err(storage)? {
            for i in 0..count {
                let value = format!("{:?}", row.get_ref(i).map_err(storage)?);
                all.update((value.len() as u64).to_le_bytes());
                all.update(value);
            }
        }
        all.update(sql);
    }
    Ok(format!("{:x}", all.finalize()))
}

/// Removes an unfinished file.
struct Part(PathBuf);
impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stream(from: &Path, mut each: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<String> {
    let mut input = fs::File::open(from)?;
    let mut all = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(format!("{:x}", all.finalize()));
        }
        all.update(&buffer[..count]);
        each(&buffer[..count])?;
    }
}

fn hash(file: &Path) -> io::Result<String> {
    stream(file, |_| Ok(()))
}

/// Copy a file to disk. Returns its size and SHA-256.
fn copy(from: &Path, to: &Path) -> io::Result<(u64, String)> {
    let mut out = fs::File::create(to)?;
    let mut size = 0;
    let sha256 = stream(from, |bytes| {
        size += bytes.len() as u64;
        out.write_all(bytes)
    })?;
    out.sync_all()?;
    Ok((size, sha256))
}

/// Make new names in a directory last. Windows does that by itself.
fn sync_folder(folder: &Path) -> io::Result<()> {
    if cfg!(unix) {
        fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "files/tests.rs"]
mod tests;
