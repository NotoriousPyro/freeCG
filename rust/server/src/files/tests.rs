// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;

struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("freecg-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
    fn store(&self) -> FileStore {
        let root = self.0.join("store");
        fs::create_dir_all(&root).unwrap();
        FileStore::open(root).unwrap()
    }
    /// An index of one commit whose only function has this name.
    fn index(&self, commit: &str, name: &str) -> PathBuf {
        let path = self.0.join(format!("{commit}-{name}.db"));
        let _ = fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        freecg_sqlite::layout::create(&db).unwrap();
        for (key, value) in [("freecg_commit", commit), ("freecg_scope", NATIVE_SCOPE)] {
            db.execute(
                "INSERT INTO project_metadata(key,value,updated_at) VALUES(?,?,0)",
                [key, value],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO files(path,content_hash,language,size,modified_at,indexed_at)
             VALUES('a.rs','h','rust',1,0,0)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,end_line,
                start_column,end_column,updated_at)
             VALUES(?1,'function',?1,?1,'a.rs','rust',1,1,0,1,0)",
            [name],
        )
        .unwrap();
        path
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn view(generation: u64) -> View {
    View {
        repository: "shop/../x".into(),
        generation,
    }
}

fn publish(store: &FileStore, index: &Path, generation: u64, expected: u64) -> Result<bool> {
    let name = index.file_name().unwrap().to_str().unwrap();
    let commit = name.split('-').next().unwrap();
    store.publish(index, &view(generation), expected, commit, || true)
}

fn has(store: &FileStore, generation: u64, name: &str) -> bool {
    let reader = store.pin(view(generation)).unwrap();
    let nodes = reader.nodes(&[name.into()], &AtomicBool::new(false));
    nodes.unwrap()[0].is_some()
}

#[test]
fn a_publication_needs_the_visible_generation_and_a_new_number() {
    let folder = Folder::new("publish");
    let store = folder.store();
    let (one, two) = (folder.index("c1", "one"), folder.index("c2", "two"));
    assert_eq!(publish(&store, &one, 1, 0), Ok(false));
    assert!(has(&store, 1, "one"));
    // Two publishers that saw the same generation: the second one loses.
    assert_eq!(publish(&store, &two, 2, 1), Ok(false));
    assert_eq!(publish(&store, &one, 3, 1), Err(Error::Conflict));
    assert_eq!(store.pin(view(1)).err(), Some(Error::WrongView));
    assert!(has(&store, 2, "two") && !has(&store, 2, "one"));
    // The same job again is a success. Another graph for it is not.
    assert_eq!(publish(&store, &two, 2, 1), Ok(true));
    assert_eq!(
        publish(&store, &folder.index("c2", "other"), 2, 1),
        Err(Error::Conflict)
    );
    assert_eq!(
        store.publish(&two, &view(3), 2, "c1", || true),
        Err(Error::WrongView)
    );
    assert_eq!(store.discover(&["shop/../x".into()]).unwrap().len(), 1);
    assert!(store.discover(&["other".into()]).unwrap().is_empty());
}

#[test]
fn nothing_is_visible_if_the_permission_ends_during_a_publication() {
    let folder = Folder::new("permission");
    let store = folder.store();
    let index = folder.index("c1", "one");
    let asked = std::cell::Cell::new(0);
    let once = || asked.replace(asked.get() + 1) == 0;
    let result = store.publish(&index, &view(1), 0, "c1", once);
    assert_eq!(result, Err(Error::WrongView));
    assert_eq!(store.pin(view(1)).err(), Some(Error::WrongView));
    // The number is still free, also with the file that was left there.
    assert_eq!(publish(&store, &index, 1, 0), Ok(false));
    assert!(has(&store, 1, "one"));
}

#[test]
fn a_rolled_back_or_deleted_number_stays_spent() {
    let folder = Folder::new("rollback");
    let store = folder.store();
    for n in 1..=4 {
        let index = folder.index(&format!("c{n}"), &format!("f{n}"));
        publish(&store, &index, n, n - 1).unwrap();
    }
    let name = "shop/../x";
    assert_eq!(store.rollback(name, 3, 2), Err(Error::Conflict));
    store.rollback(name, 4, 3).unwrap();
    assert!(has(&store, 3, "f3"));
    let fix = folder.index("c5", "f5");
    assert_eq!(publish(&store, &fix, 4, 3), Err(Error::Conflict));
    assert_eq!(publish(&store, &fix, 5, 3), Ok(false));
    assert_eq!(store.delete(name, 5), Err(Error::Conflict));
    // The one that was rolled back does not count as kept.
    assert_eq!(store.prune(name, 2), Ok(vec![1, 2, 4]));
    assert_eq!(store.rollback(name, 5, 2), Err(Error::Conflict));
    let left = fs::read_dir(store.folder(name)).unwrap().count();
    assert_eq!(left, 2);
    assert!(has(&store, 5, "f5"));
}

#[test]
fn a_backup_is_a_store_and_damage_is_found() {
    let folder = Folder::new("backup");
    let store = folder.store();
    publish(&store, &folder.index("c1", "one"), 1, 0).unwrap();
    let copy = folder.0.join("copy");
    store.backup(&copy).unwrap();
    assert!(store.backup(&copy).is_err());
    let copy = FileStore::open(copy).unwrap();
    assert_eq!(copy.status(), store.status());
    assert!(has(&copy, 1, "one"));
    assert_eq!(copy.check(), Ok(vec![]));
    let file = copy.file("shop/../x", 1);
    drop(copy);
    fs::write(&file, b"damaged").unwrap();
    let copy = FileStore::open(folder.0.join("copy")).unwrap();
    assert_eq!(copy.check(), Ok(vec![("shop/../x".into(), 1)]));
}

#[test]
fn requests_share_a_generation_without_waiting() {
    let folder = Folder::new("threads");
    let store = folder.store();
    publish(&store, &folder.index("c1", "one"), 1, 0).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| (0..50).for_each(|_| assert!(has(&store, 1, "one"))));
        }
    });
}
