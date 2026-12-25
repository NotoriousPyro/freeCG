// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Write the nodes of a new baseline while its files are still being parsed, and
//! index them while links are made. So the linker can keep less of a file.
use super::{bootstrap, early::Early, text, *};
use crate::projection::{cells, complete, Cell, COLUMNS};
use rusqlite::params_from_iter;
use std::{
    collections::hash_map::{Entry, HashMap, RandomState},
    hash::BuildHasher,
    sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender},
    thread::JoinHandle,
};

/// Files that wait to be written.
const WAITING: usize = 64;

/// Files in any order, with their position in the order of paths.
pub(super) type Give = SyncSender<(usize, Arc<Doc>)>;
type Renames = Vec<(i64, String)>;

/// The database, the number of its nodes, and who lets others read their names.
type Written = (Connection, i64, Early);

/// A thread that owns the database until it is done with the nodes.
pub(super) struct Writer {
    files: Option<Give>,
    renames: Option<Sender<Renames>>,
    thread: Option<JoinHandle<Result<Written>>>,
}

impl Writer {
    /// `indexes` are those of all tables, each with its table.
    pub fn start(
        db: Connection,
        checkout: &Path,
        path: &Path,
        indexes: Vec<(String, String)>,
    ) -> Self {
        let (checkout, path) = (checkout.to_owned(), path.to_owned());
        let (files, waiting) = sync_channel(WAITING);
        let (renames, renamed) = channel();
        let thread = std::thread::spawn(move || {
            let triggers = drop_triggers(&db)?;
            let text = text::Index::start(&db, &path)?;
            let count = write(&db, waiting, &text)?;
            db.execute_batch("COMMIT").map_err(storage)?;
            // The next connection has no old state of the full-text index, and no pages
            // while links take most of the memory.
            db.close().map_err(|(_, e)| storage(e))?;
            let early = Early::show(&checkout, &path);
            let db = bootstrap::open_new(&path)?;
            text.finish(&db)?;
            db.execute_batch("BEGIN").map_err(storage)?;
            for sql in &triggers {
                db.execute_batch(sql).map_err(storage)?;
            }
            // Who reads names early uses no index, and gets no answer if the schema
            // changes at that moment.
            let never = AtomicBool::new(false);
            bootstrap::create_indexes(&db, &indexes, |table| table == "nodes", &never)?;
            // Without a sender the links have failed.
            let renames = renamed.recv().map_err(|_| Error::Cancelled)?;
            early.hidden(|| rename(&db, &renames))?;
            Ok((db, count, early))
        });
        Self {
            files: Some(files),
            renames: Some(renames),
            thread: Some(thread),
        }
    }

    pub fn files(&self) -> Option<&Give> {
        self.files.as_ref()
    }

    /// There are no more files.
    pub fn close(&mut self) {
        self.files = None;
    }

    /// Nodes, by rowid, whose name is not the one in their file.
    pub fn rename(&self, renames: Renames) {
        // It fails only after an error, which `finish` returns.
        if let Some(give) = &self.renames {
            let _ = give.send(renames);
        }
    }

    pub fn finish(mut self) -> Result<Written> {
        self.close();
        self.renames = None;
        let thread = self.thread.take().ok_or(Error::Corrupt)?;
        thread.join().map_err(|_| Error::Corrupt)?
    }
}

/// The file must be closed before anybody can remove it.
impl Drop for Writer {
    fn drop(&mut self) {
        self.close();
        self.renames = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The reference inserts in path and extraction order, and row order breaks search
/// ties. It also keeps the nodes of one file on neighbouring pages. A repeated id has
/// the place of its first node and the content of its last.
fn write(db: &Connection, files: Receiver<(usize, Arc<Doc>)>, text: &text::Index) -> Result<i64> {
    let columns = COLUMNS.join(",");
    let marks = "?,".repeat(COLUMNS.len());
    let mut insert = db
        .prepare(&format!(
            "INSERT INTO nodes({columns},updated_at) VALUES({marks}0)"
        ))
        .map_err(storage)?;
    let mut replace = db
        .prepare(&format!(
            "UPDATE nodes SET ({columns})=({}) WHERE rowid=?",
            marks.trim_end_matches(',')
        ))
        .map_err(storage)?;
    let mut old = db
        .prepare("SELECT id,name,qualified_name,docstring,signature FROM nodes WHERE rowid=?")
        .map_err(storage)?;
    // There is no index of ids yet. Two hashes of an id stand for it.
    let hashers = [RandomState::new(), RandomState::new()];
    let mut rows: HashMap<[u64; 2], i64> = HashMap::new();
    let mut early = BTreeMap::new();
    let mut next = 0;
    for (at, file) in files {
        early.insert(at, file);
        while let Some(file) = early.remove(&next) {
            next += 1;
            let nodes = file.value()["nodes"].as_array().ok_or(Error::Corrupt)?;
            let (mut new, mut changed) = (Vec::with_capacity(nodes.len()), Vec::new());
            let known = nodes.iter().enumerate();
            for (at, node) in known.filter(|(_, node)| complete(node).is_some()) {
                let cells = cells(node)?;
                let id = complete(node);
                let row = rows.len() as i64 + 1;
                match rows.entry(hashers.each_ref().map(|own| own.hash_one(id))) {
                    Entry::Vacant(entry) => {
                        entry.insert(row);
                        new.push((at, row));
                        insert.execute(params_from_iter(&cells))
                    }
                    Entry::Occupied(first) => {
                        let texts = old.query_row([first.get()], |r| {
                            Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?])
                        });
                        changed.push((at, *first.get(), texts.map_err(storage)?));
                        let row = Cell::Int(u32::try_from(*first.get()).map_err(storage)?);
                        replace.execute(params_from_iter(cells.iter().chain([&row])))
                    }
                }
                .map_err(storage)?;
            }
            text.add(text::Nodes { file, new, changed });
        }
    }
    db.query_row("SELECT coalesce(max(rowid),0) FROM nodes", [], |r| r.get(0))
        .map_err(storage)
}

/// Drop what keeps the full-text index in step with the nodes. Then it would be written
/// out for each node, which takes far longer.
fn drop_triggers(db: &Connection) -> Result<Vec<String>> {
    let sql = "SELECT name,sql FROM sqlite_master WHERE type='trigger' AND tbl_name='nodes'
        ORDER BY rowid";
    let all: Vec<(String, String)> = db
        .prepare(sql)
        .and_then(|mut stmt| {
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .map_err(storage)?;
    for (name, _) in &all {
        db.execute_batch(&format!("DROP TRIGGER \"{name}\""))
            .map_err(storage)?;
    }
    Ok(all.into_iter().map(|(_, sql)| sql).collect())
}

/// Give some nodes another name. The triggers change the full-text index as well.
fn rename(db: &Connection, renames: &Renames) -> Result<()> {
    let mut rename = db
        .prepare("UPDATE nodes SET name=?2 WHERE rowid=?1")
        .map_err(storage)?;
    for (rowid, name) in renames {
        rename.execute(params![rowid, name]).map_err(storage)?;
    }
    Ok(())
}
