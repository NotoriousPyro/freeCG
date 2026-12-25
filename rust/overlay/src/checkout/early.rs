// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Symbols by name from an index that this process is still making. All nodes are written
//! long before it is done. Nobody changes their pages then, except to rename some.
use super::*;
use std::sync::{MutexGuard, RwLock};

/// The database of each checkout. `None` while it must not be read.
type Shown = Arc<RwLock<Option<PathBuf>>>;
static SHOWN: Mutex<BTreeMap<PathBuf, Shown>> = Mutex::new(BTreeMap::new());

fn all() -> MutexGuard<'static, BTreeMap<PathBuf, Shown>> {
    SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lets others read the names until it is dropped, which waits for those who do.
pub(super) struct Early {
    checkout: PathBuf,
    shown: Shown,
}

impl Early {
    pub fn show(checkout: &Path, database: &Path) -> Self {
        let shown = Shown::new(RwLock::new(Some(database.into())));
        all().insert(checkout.into(), shown.clone());
        Self {
            checkout: checkout.into(),
            shown,
        }
    }

    /// Nobody reads while this runs.
    pub fn hidden<T>(&self, change: impl FnOnce() -> T) -> T {
        let _guard = self.shown.write().unwrap_or_else(|e| e.into_inner());
        change()
    }
}

impl Drop for Early {
    fn drop(&mut self) {
        let mut all = all();
        if (all.get(&self.checkout)).is_some_and(|shown| Arc::ptr_eq(shown, &self.shown)) {
            all.remove(&self.checkout);
        }
        drop(all);
        *self.shown.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// A symbol of an unfinished index.
#[derive(Debug, PartialEq)]
pub struct Named {
    pub name: String,
    pub kind: String,
    pub file: String,
    pub line: u32,
    pub signature: Option<String>,
}

/// Whether `named` can answer for this checkout now.
pub fn ready(checkout: &Path) -> bool {
    all().contains_key(checkout)
}

/// Symbols of these names, in any case. If there are none, those that contain the first.
/// Only committed files are in it. `None` without an index that can be read.
pub fn named(checkout: &Path, names: &[String], limit: usize) -> Option<Vec<Named>> {
    let shown = all().get(checkout)?.clone();
    let shown = shown.try_read().ok()?;
    let db = open(shown.as_ref()?).ok()?;
    let names: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    let first = names.first()?;
    let list = json!(names).to_string();
    let exact = "lower(name) IN (SELECT value FROM json_each(?1))";
    let part = "?1<>'' AND instr(lower(name),?1)";
    let found = select(&db, exact, &list, limit).ok()?;
    if !found.is_empty() {
        return Some(found);
    }
    select(&db, part, first, limit).ok()
}

/// The writer holds its lock all the time, so this takes none.
fn open(database: &Path) -> rusqlite::Result<Connection> {
    let path = database.to_string_lossy().replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    let path = path.replace('%', "%25").replace('?', "%3f");
    let path = path.replace('#', "%23");
    let root = if path.starts_with('/') { "" } else { "/" };
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    Connection::open_with_flags(format!("file://{root}{path}?immutable=1"), flags)
}

/// Shorter names first, as they are nearer to what was asked. No index is finished.
/// Signatures of settings can hold secrets.
fn select(db: &Connection, which: &str, value: &str, limit: usize) -> rusqlite::Result<Vec<Named>> {
    let sql = format!(
        "SELECT name,kind,file_path,start_line,
            iif(language IN ('yaml','properties'),NULL,signature)
        FROM nodes NOT INDEXED WHERE {which} AND kind NOT IN ('import','export') ORDER BY length(name),rowid LIMIT ?2"
    );
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![value, limit as i64], |r| {
        Ok(Named {
            name: r.get(0)?,
            kind: r.get(1)?,
            file: r.get(2)?,
            line: r.get(3)?,
            signature: r.get(4)?,
        })
    })?;
    rows.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_while_the_writer_holds_the_database() {
        let dir = std::env::temp_dir().join(format!("freecg early#%-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("base.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=OFF; BEGIN").unwrap();
        freecg_sqlite::layout::create(&db).unwrap();
        db.execute_batch(
            "INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,
                end_line,start_column,end_column,updated_at) VALUES
            ('a','function','loadUser','loadUser','a.ts','typescript',3,4,0,0,0),
            ('b','import','loadUser','loadUser','b.ts','typescript',1,1,0,0,0);
            COMMIT; BEGIN EXCLUSIVE; INSERT INTO files VALUES('a.ts','','',0,0,0,0,NULL,NULL)",
        )
        .unwrap();
        let ask = |name: &str| {
            let found = named(&dir, &[name.into()], 5)?;
            Some(
                found
                    .into_iter()
                    .map(|n| (n.name, n.file, n.line))
                    .collect(),
            )
        };
        let user = || Some(vec![("loadUser".to_owned(), "a.ts".to_owned(), 3)]);
        assert_eq!(ask("loadUser"), None);
        let early = Early::show(&dir, &path);
        assert!(ready(&dir));
        assert_eq!(ask("LoadUser"), user());
        assert_eq!(ask("user"), user());
        assert_eq!(ask("other"), Some(vec![]));
        early.hidden(|| assert_eq!(ask("loadUser"), None));
        drop(early);
        assert_eq!(ask("loadUser"), None);
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }
}
