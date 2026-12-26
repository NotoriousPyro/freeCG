// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The full-text index of a new baseline. A thread makes it in a database of its own
//! while files are still being parsed, and its tables are copied into the baseline.
use super::*;
use crate::projection::{cells, Cell};
use rusqlite::params_from_iter;
use std::{
    sync::mpsc::{sync_channel, Receiver, SyncSender},
    thread::JoinHandle,
};

/// Files that wait to be indexed.
const WAITING: usize = 64;
/// Words kept before they are sorted and written, in bytes. The default is 1 MB.
const KEPT: i64 = 64 << 20;
/// The columns of the index among those of a node.
const PLACES: [usize; 5] = [0, 2, 6, 10, 11];
/// The tables of the index that depend on the nodes.
const TABLES: [&str; 3] = ["nodes_fts_data", "nodes_fts_idx", "nodes_fts_docsize"];

/// The texts of a node that a later node with its id replaces.
pub(super) type Old = [Option<String>; 5];

/// Nodes of a file by position: new ones with their rowid, and those that replace one.
pub(super) struct Nodes {
    pub file: Arc<Doc>,
    pub new: Vec<(usize, i64)>,
    pub changed: Vec<(usize, i64, Old)>,
}

pub(super) struct Index {
    path: PathBuf,
    give: Option<SyncSender<Nodes>>,
    thread: Option<JoinHandle<Result<()>>>,
}

impl Index {
    /// For the baseline at `path`, whose tables exist.
    pub fn start(db: &Connection, path: &Path) -> Result<Self> {
        let mut name = path.as_os_str().to_owned();
        name.push("-text");
        let path = PathBuf::from(name);
        let sql = "SELECT sql FROM sqlite_master WHERE name='nodes_fts'";
        let table: String = db.query_row(sql, [], |r| r.get(0)).map_err(storage)?;
        let (give, nodes) = sync_channel(WAITING);
        let own = path.clone();
        let thread = std::thread::spawn(move || fill(&own, &table, nodes));
        Ok(Self {
            path,
            give: Some(give),
            thread: Some(thread),
        })
    }

    pub fn add(&self, nodes: Nodes) {
        // It fails only after an error, which `finish` returns.
        if let Some(give) = &self.give {
            let _ = give.send(nodes);
        }
    }

    /// Copy the index into the baseline. The connection must not have used it, nor be in
    /// a transaction.
    pub fn finish(mut self, db: &Connection) -> Result<()> {
        self.stop()?;
        let path = self.path.to_str().ok_or(Error::Unsupported)?;
        db.execute("ATTACH ? AS text", [path]).map_err(storage)?;
        let copy: String = TABLES
            .iter()
            .map(|name| {
                format!(
                    "DELETE FROM main.{name}; INSERT INTO main.{name} SELECT * FROM text.{name};"
                )
            })
            .collect();
        db.execute_batch(&format!("BEGIN; {copy} COMMIT; DETACH text"))
            .map_err(storage)
    }

    fn stop(&mut self) -> Result<()> {
        self.give = None;
        match self.thread.take() {
            Some(thread) => thread.join().map_err(|_| Error::Corrupt)?,
            None => Ok(()),
        }
    }
}

impl Drop for Index {
    fn drop(&mut self) {
        let _ = self.stop();
        let _ = fs::remove_file(&self.path);
    }
}

/// SQLite does not merge what it has written until there are 16 parts, as each merge
/// writes the words again.
fn fill(path: &Path, table: &str, nodes: Receiver<Nodes>) -> Result<()> {
    fs::File::create_new(path).map_err(storage)?;
    let alone = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(path, alone).map_err(storage)?;
    db.execute_batch(&format!(
        "PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF; PRAGMA cache_size=-16384; BEGIN;
        {table}; INSERT INTO nodes_fts(nodes_fts,rank) VALUES('hashsize',{KEPT});
        INSERT INTO nodes_fts(nodes_fts,rank) VALUES('automerge',0)"
    ))
    .map_err(storage)?;
    let columns = "rowid,id,name,qualified_name,docstring,signature";
    let mut insert = db
        .prepare(&format!(
            "INSERT INTO nodes_fts({columns}) VALUES(?,?,?,?,?,?)"
        ))
        .map_err(storage)?;
    let mut delete = db
        .prepare(&format!(
            "INSERT INTO nodes_fts(nodes_fts,{columns}) VALUES('delete',?,?,?,?,?,?)"
        ))
        .map_err(storage)?;
    for Nodes { file, new, changed } in nodes {
        let all = file.value()["nodes"].as_array().ok_or(Error::Corrupt)?;
        let mut add = |at: usize, row: i64| -> Result<()> {
            let cells = cells(all.get(at).ok_or(Error::Corrupt)?)?;
            let row = Cell::Int(u32::try_from(row).map_err(storage)?);
            let texts = PLACES.iter().map(|place| &cells[*place]);
            insert
                .execute(params_from_iter([&row].into_iter().chain(texts)))
                .map_err(storage)?;
            Ok(())
        };
        for (at, row) in new {
            add(at, row)?;
        }
        for (at, row, [id, name, qualified, doc, signature]) in changed {
            delete
                .execute(params![row, id, name, qualified, doc, signature])
                .map_err(storage)?;
            add(at, row)?;
        }
    }
    drop((insert, delete));
    db.execute_batch("COMMIT").map_err(storage)?;
    db.close().map_err(|(_, e)| storage(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use freecg_sqlite::layout;

    #[test]
    fn the_copy_answers_as_an_index_of_the_nodes() {
        let path = std::env::temp_dir().join(format!("freecg-text-{}.db", std::process::id()));
        let _ = fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        layout::create(&db).unwrap();
        db.execute_batch("DROP TRIGGER nodes_ai").unwrap();
        let node = |id: &str, name: &str, doc: &str| {
            json!({"id": id, "kind": "function", "name": name, "filePath": "a.ts", "startLine": 1,
                "startColumn": 0, "qualifiedName": name, "language": "typescript", "endLine": 1,
                "endColumn": 1, "docstring": doc})
        };
        let index = Index::start(&db, &path).unwrap();
        let all = [
            node("a", "open", "Reads a door"),
            node("b", "close", "Shuts a door"),
            node("a", "lock", "Keeps a gate"),
        ];
        let file = Arc::new(Doc::from(
            serde_json::from_value::<Facts>(json!({"nodes": all})).unwrap(),
        ));
        let old = ["a", "open", "open", "Reads a door", ""].map(|t| Some(t.to_owned()));
        let old = old.map(|t| t.filter(|t| !t.is_empty()));
        let (new, changed) = (vec![(0, 1), (1, 2)], vec![(2, 1, old)]);
        index.add(Nodes { file, new, changed });
        for (row, node) in [(1, &all[2]), (2, &all[1])] {
            db.execute(
                "INSERT INTO nodes(rowid,id,kind,name,qualified_name,file_path,language,start_line,
                    end_line,start_column,end_column,docstring,updated_at)
                VALUES(?,?,'function',?3,?3,'a.ts','typescript',1,1,0,1,?,0)",
                params![
                    row,
                    node["id"].as_str(),
                    node["name"].as_str(),
                    node["docstring"].as_str()
                ],
            )
            .unwrap();
        }
        let left = index.path.clone();
        db.close().unwrap();
        let db = Connection::open(&path).unwrap();
        index.finish(&db).unwrap();
        assert!(!left.exists());
        let find = |word: &str| -> Vec<i64> {
            let sql = "SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ? ORDER BY rowid";
            let mut stmt = db.prepare(sql).unwrap();
            let rows = stmt.query_map([word], |r| r.get(0)).unwrap();
            rows.collect::<rusqlite::Result<_>>().unwrap()
        };
        assert_eq!(find("door"), [2]);
        assert_eq!(find("gate"), [1]);
        assert!(find("open").is_empty());
        let check = "INSERT INTO nodes_fts(nodes_fts,rank) VALUES('integrity-check',1)";
        db.execute_batch(check).unwrap();
        db.close().unwrap();
        fs::remove_file(&path).unwrap();
    }
}
