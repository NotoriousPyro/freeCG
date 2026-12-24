// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The compact layout answers like the tables of the reference.
use freecg_contracts::{Direction, Error, Reader, Search, View};
use freecg_overlay::{
    catalog::{Catalog, Filter, Symbol},
    checkout::{config, Checkout, Extractor},
};
use freecg_sqlite::{callees, callers, impact, SqliteReader};
use freecg_worktrees::inventory::Project;
use rusqlite::{types::Value, Connection};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

static GO: AtomicBool = AtomicBool::new(false);

/// On macOS this folder is behind a link, which the cache refuses.
fn temp() -> std::path::PathBuf {
    let temp = std::env::temp_dir();
    match cfg!(windows) {
        true => temp,
        false => temp.canonicalize().unwrap(),
    }
}

fn view() -> View {
    View {
        repository: "layout".into(),
        generation: 1,
    }
}

const NODES: &str = "id,kind,name,qualified_name,file_path,language,start_line,end_line,
    start_column,end_column,docstring,signature,visibility,is_exported,is_async,is_static,
    is_abstract,decorators,type_parameters,return_type,updated_at";
const EDGES: &str = "source,target,kind,metadata,line,col,provenance";
const REFS: &str = "from_node_id,reference_name,reference_kind,line,col,candidates,
    file_path,language,status,name_tail";
const FILES: &str =
    "path,content_hash,language,size,modified_at,indexed_at,node_count,errors,scip_doc_hash";

fn rows(db: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut stmt = db.prepare(sql).unwrap();
    let count = stmt.column_count();
    let rows = stmt.query_map([], |r| (0..count).map(|i| r.get(i)).collect());
    rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
}

fn symbols(found: Vec<(Symbol, f64)>) -> Vec<String> {
    found.iter().map(|found| format!("{found:?}")).collect()
}

/// Compare every answer that a query can get from two databases.
fn compare(old: &Path, new: &Path, root: &Path) {
    let [a, b] = [old, new].map(|path| SqliteReader::open(path, view()).unwrap());
    let ids = a.ids(&GO).unwrap();
    assert!(!ids.is_empty());
    assert_eq!(ids, b.ids(&GO).unwrap());
    let mut asked = ids.clone();
    asked.push("absent".into());
    let mut edges = 0;
    for batch in asked.chunks(700) {
        assert_eq!(a.nodes(batch, &GO).unwrap(), b.nodes(batch, &GO).unwrap());
        for direction in [Direction::Incoming, Direction::Outgoing] {
            let expected = a.edges(batch, direction, &GO).unwrap();
            edges += expected.iter().map(Vec::len).sum::<usize>();
            assert_eq!(expected, b.edges(batch, direction, &GO).unwrap());
        }
    }
    assert!(edges > ids.len());
    for (table, columns) in [
        ("nodes", NODES),
        ("unresolved_refs", REFS),
        ("files", FILES),
    ] {
        let sql = format!("SELECT {columns} FROM {table} ORDER BY {columns}");
        let [a, b] = [&a, &b].map(|reader| reader.query(|db| Ok(rows(db, &sql))).unwrap());
        assert!(a == b, "{table}");
    }
    let nothing = Default::default();
    assert_eq!(
        a.compiler_partition(&nothing, &GO).unwrap(),
        b.compiler_partition(&nothing, &GO).unwrap()
    );

    let [left, right] = [old, new].map(|path| Catalog::over(path, root).unwrap());
    let both = [&left, &right];
    let same = |answer: &dyn Fn(&Catalog) -> String| {
        let [a, b] = both.map(answer);
        assert_eq!(a, b);
    };
    same(&|c| format!("{:?}", c.files()));
    same(&|c| format!("{:?}", c.totals().unwrap()));
    same(&|c| format!("{:?}", c.unlinked().unwrap()));
    same(&|c| format!("{:?}", c.busiest(&GO).unwrap()));
    for file in left.files().iter().step_by(1 + left.files().len() / 40) {
        same(&|c| format!("{:?}", c.in_file(&file.path).unwrap()));
        same(&|c| format!("{:?}", c.dependents(&file.path, &GO).unwrap()));
    }
    let kinds = |kinds: &[&str], languages: &[&str]| Filter {
        kinds: kinds.iter().map(|k| k.to_string()).collect(),
        languages: languages.iter().map(|l| l.to_string()).collect(),
    };
    let filters = [
        kinds(&[], &[]),
        kinds(&["function", "method"], &[]),
        kinds(&["class"], &["typescript", "python"]),
    ];
    // A misspelt name scans all names, so ask less of a very large graph.
    let samples = if ids.len() > 200_000 { 12 } else { 60 };
    let step = 1 + ids.len() / samples;
    for id in ids.iter().step_by(step) {
        let node = a.nodes(std::slice::from_ref(id), &GO).unwrap().remove(0);
        let name = node.unwrap().name;
        for depth in [1, 3] {
            let run = [callers, callees].map(|walk| walk(&a, id, depth, &GO).unwrap());
            assert_eq!(
                run,
                [callers, callees].map(|w| w(&b, id, depth, &GO).unwrap())
            );
        }
        let expected = impact(&a, id, 2, &GO).unwrap();
        assert_eq!(expected, impact(&b, id, 2, &GO).unwrap());
        let half: String = name.chars().take(4).collect();
        let typo = format!("{name}q");
        for text in [&name, &half, &typo] {
            assert_eq!(
                a.search(&view(), text, 20).unwrap(),
                b.search(&view(), text, 20).unwrap()
            );
            for filter in &filters {
                same(&|c| format!("{:?}", symbols(c.search(text, 20, filter).unwrap())));
            }
        }
        same(&|c| format!("{:?}", c.named(&name).unwrap()));
        same(&|c| format!("{:?}", c.prefixed(&half, 30).unwrap()));
        let names = [name.clone(), half];
        same(&|c| symbols(c.exact(&names, 30, &["function", "class"], &GO).unwrap()).concat());
    }
    for filter in &filters[1..] {
        same(&|c| symbols(c.search("", 50, filter).unwrap()).concat());
    }
}

/// The graph of a database in the tables of the reference.
fn reference(from: &Path, to: &Path) {
    let db = Connection::open(to).unwrap();
    db.execute_batch(include_str!("../../sqlite/schema.sql"))
        .unwrap();
    db.execute("ATTACH ? AS compact", [from.to_str().unwrap()])
        .unwrap();
    for (table, columns, order) in [
        ("nodes", NODES, "rowid"),
        ("edges", EDGES, EDGES),
        ("files", FILES, "path"),
        ("unresolved_refs", REFS, "id"),
    ] {
        let sql = format!(
            "INSERT INTO main.{table}({columns}) SELECT {columns} FROM compact.{table} ORDER BY {order}"
        );
        assert!(db.execute(&sql, []).unwrap() > 0, "{table}");
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            // What npm installed for the checks.
            if !from.ends_with("node_modules") {
                copy(&from, &to);
            }
        } else if from
            .extension()
            .is_some_and(|e| ["ts", "js", "cjs", "py"].iter().any(|known| e == *known))
        {
            fs::copy(from, to).unwrap();
        }
    }
}

/// Part of this repository: scripts in Python and JavaScript, and fixtures in TypeScript.
#[test]
fn compact_answers_like_the_reference() {
    let name = format!("freecg-layout-{}", std::process::id());
    let folder = Folder(temp().join(name));
    let (repo, cache) = (folder.0.join("repo"), folder.0.join("cache"));
    fs::create_dir_all(&cache).unwrap();
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for part in [
        "baseline",
        "rust/cli",
        "rust/extraction/fixtures",
        "rust/postgres",
        "rust/server",
        "rust/sync",
    ] {
        copy(&own.join(part), &repo.join(part));
    }
    let dynamic = "def one(o, x):\n    return getattr(o, x)()\n";
    fs::write(repo.join("dynamic.py"), dynamic).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "-A"],
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "all",
        ],
    ] {
        let git = Command::new("git").current_dir(&repo).args(args).output();
        assert!(git.unwrap().status.success());
    }
    let project = Project::load(&repo);
    let config = config(&Extractor::Recovering, &project);
    let build = folder.0.join("build");
    fs::create_dir(&build).unwrap();
    let (checkout, parsed) = Checkout::attach(
        &cache,
        &repo,
        &build.join("base.db"),
        &config,
        &GO,
        Extractor::Recovering,
        project,
    )
    .unwrap();
    assert!(parsed > 40);
    // Every node and link of the database against a graph made from the files.
    checkout.prime(&GO).unwrap();
    let places = checkout.run_time_names(&checkout.sync(&GO).unwrap(), &GO);
    assert!(places.unwrap().iter().any(|p| p.path == "dynamic.py"));

    let folders = fs::read_dir(&cache).unwrap().flatten();
    let mut found = folders.map(|e| e.path().join("baseline.sqlite"));
    let new = found.find(|path| path.is_file()).unwrap();
    let old = folder.0.join("reference.db");
    reference(&new, &old);
    compare(&old, &new, &repo);
    let size = |path: &Path| fs::metadata(path).unwrap().len();
    assert!(size(&new) * 2 < size(&old));
}

/// Two databases of one commit, for example from two versions of freeCG.
#[test]
#[ignore = "needs FREECG_OLD_DB and FREECG_NEW_DB"]
fn two_databases_answer_alike() {
    let [old, new] =
        ["FREECG_OLD_DB", "FREECG_NEW_DB"].map(|name| PathBuf::from(std::env::var(name).unwrap()));
    compare(&old, &new, &new);
}

#[test]
fn other_versions_are_refused() {
    let name = format!("freecg-layout-version-{}", std::process::id());
    let folder = Folder(temp().join(name));
    fs::create_dir(&folder.0).unwrap();
    let path = folder.0.join("base.db");
    let db = Connection::open(&path).unwrap();
    freecg_sqlite::layout::create(&db).unwrap();
    assert!(SqliteReader::open(&path, view()).is_ok());
    db.execute("INSERT INTO schema_versions VALUES(1002,0,'later')", [])
        .unwrap();
    assert_eq!(
        SqliteReader::open(&path, view()).err(),
        Some(Error::Unsupported)
    );
}
