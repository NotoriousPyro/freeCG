// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Random edits, publications, rollbacks and deletions in several repositories
//! of one database. Every generation is also published as the only one of a
//! repository of its own. After each step all kept generations must give the
//! answers of their full copies. FREECG_SEED and FREECG_STEPS repeat a run.
use freecg_contracts::{Direction, Error, Reader, Search, View};
use freecg_postgres::import::{publish_incremental, publish_sqlite};
use freecg_postgres::{PgReader, PgStore};
use freecg_sqlite::SqliteReader;
use postgres::Client;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

struct Chance(u64);

impl Chance {
    fn below(&mut self, limit: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Clone>(&mut self, from: &[T]) -> Option<T> {
        (!from.is_empty()).then(|| from[self.below(from.len())].clone())
    }
}

/// Few names, lines and texts, so that equal rows and old values come back.
#[derive(Clone, Default)]
struct Graph {
    /// Path to a number that stands for the content.
    files: BTreeMap<String, usize>,
    /// Symbol to file, name and line.
    nodes: BTreeMap<String, (String, usize, usize)>,
    /// Source, target, line and text. Equal ones are separate links.
    edges: Vec<(String, String, Option<usize>, usize)>,
    /// Symbol and name.
    refs: Vec<(String, usize)>,
    /// File and symbol, for the tables of compiler evidence.
    scip: Vec<(String, String)>,
    words: BTreeSet<usize>,
    note: usize,
}

const WORDS: [&str; 7] = [
    "parseConfig",
    "loadUser",
    "UserStore",
    "render_page",
    "caf\u{e9}",
    "x",
    "publish",
];

impl Graph {
    fn edit(&mut self, chance: &mut Chance) {
        for _ in 0..1 + chance.below(6) {
            let files: Vec<_> = self.files.keys().cloned().collect();
            let nodes: Vec<_> = self.nodes.keys().cloned().collect();
            match chance.below(14) {
                0 | 1 => {
                    let path = format!("src/f{}.ts", chance.below(8));
                    self.files.insert(path, chance.below(3));
                }
                2 => {
                    if let Some(path) = chance.pick(&files) {
                        self.files.remove(&path);
                    }
                }
                // Also moves a symbol to another file under the same ID.
                3..=6 => {
                    if let Some(path) = chance.pick(&files) {
                        let id = format!("function:{}", chance.below(24));
                        let node = (path, chance.below(WORDS.len()), 1 + chance.below(3));
                        self.nodes.insert(id, node);
                    }
                }
                7 => {
                    if let Some(id) = chance.pick(&nodes) {
                        self.nodes.remove(&id);
                    }
                }
                8 | 9 => {
                    if let (Some(a), Some(b)) = (chance.pick(&nodes), chance.pick(&nodes)) {
                        let line = (!chance.one_in(3)).then(|| chance.below(2));
                        let edge = (a, b, line, chance.below(3));
                        for _ in 0..1 + chance.below(3) {
                            self.edges.push(edge.clone());
                        }
                    }
                }
                10 if !self.edges.is_empty() => {
                    self.edges.swap_remove(chance.below(self.edges.len()));
                }
                11 => {
                    if let Some(id) = chance.pick(&nodes) {
                        self.refs.push((id, chance.below(3)));
                    }
                }
                12 => {
                    if let (Some(path), Some(id)) = (chance.pick(&files), chance.pick(&nodes)) {
                        self.scip.push((path, id));
                    }
                    self.words = (0..chance.below(6)).collect();
                }
                _ => self.note = chance.below(3),
            }
        }
        let files = &self.files;
        self.nodes.retain(|_, node| files.contains_key(&node.0));
        let nodes = &self.nodes;
        self.edges
            .retain(|e| nodes.contains_key(&e.0) && nodes.contains_key(&e.1));
        self.refs.retain(|r| nodes.contains_key(&r.0));
        self.scip
            .retain(|s| files.contains_key(&s.0) && nodes.contains_key(&s.1));
    }

    fn write(&self, empty: &Path, path: &Path) {
        std::fs::copy(empty, path).unwrap();
        let mut db = rusqlite::Connection::open(path).unwrap();
        let tx = db.transaction().unwrap();
        for (path, content) in &self.files {
            let hash = format!("{content:064x}");
            tx.execute("INSERT INTO files(path,content_hash,language,size,modified_at,indexed_at) VALUES(?1,?2,'typescript',?3,?3+0.5,0)",
                rusqlite::params![path, hash, content]).unwrap();
        }
        for (id, (file, name, line)) in &self.nodes {
            tx.execute("INSERT INTO nodes(id,kind,name,qualified_name,file_path,language,start_line,end_line,start_column,end_column,is_async,updated_at)
                VALUES(?1,'function',?2,?3||'.'||?2,?3,'typescript',?4,?4,0,1,?4=2,0)",
                rusqlite::params![id, WORDS[*name], file, line]).unwrap();
        }
        for (source, target, line, text) in &self.edges {
            tx.execute(
                "INSERT INTO edges(source,target,kind,line,col,metadata) VALUES(?,?,'calls',?,0,?)",
                rusqlite::params![source, target, line, format!("{{\"n\":{text}}}")],
            )
            .unwrap();
        }
        for (id, name) in &self.refs {
            tx.execute("INSERT INTO unresolved_refs(from_node_id,reference_name,reference_kind,line,col,file_path) VALUES(?,?,'calls',1,0,?)",
                rusqlite::params![id, WORDS[*name], self.nodes[id].0]).unwrap();
        }
        for (file, id) in &self.scip {
            let row = rusqlite::params![file, id];
            tx.execute("INSERT INTO scip_defs VALUES(?1,'s '||?2,?2,NULL)", row)
                .unwrap();
            tx.execute(
                "INSERT INTO scip_ext_refs VALUES(?1,'s',?2,'calls',1,2)",
                row,
            )
            .unwrap();
        }
        for word in &self.words {
            tx.execute(
                "INSERT INTO name_segment_vocab(segment,name) VALUES(?1,?1)",
                [WORDS[*word]],
            )
            .unwrap();
        }
        tx.execute("INSERT INTO project_metadata(key,value,updated_at) VALUES('index_state','complete',0),('note',?,0)",
            [self.note.to_string()]).unwrap();
        tx.commit().unwrap();
    }
}

/// An index without rows. Links may be equal, as in the native index.
fn empty(path: &Path) {
    std::fs::copy("baseline/evidence/0-sync.db", path).unwrap();
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; DROP INDEX IF EXISTS idx_edges_identity")
        .unwrap();
    for table in TABLES {
        db.execute(&format!("DELETE FROM {table}"), []).unwrap();
    }
    db.execute_batch("VACUUM").unwrap();
}

const TABLES: [&str; 8] = [
    "edges",
    "unresolved_refs",
    "nodes",
    "files",
    "name_segment_vocab",
    "project_metadata",
    "scip_defs",
    "scip_ext_refs",
];

/// Everything that the server can ask about a generation.
fn answers(reader: &PgReader) -> Vec<String> {
    let c = AtomicBool::new(false);
    let mut ids = reader.ids(&c).unwrap();
    ids.push("absent".into());
    let mut out = vec![
        format!("{ids:?}"),
        format!("{:?}", reader.nodes(&ids, &c).unwrap()),
        format!("{:?}", reader.edges(&ids, Direction::Incoming, &c).unwrap()),
        format!("{:?}", reader.edges(&ids, Direction::Outgoing, &c).unwrap()),
    ];
    for n in 0..8 {
        let path = format!("src/f{n}.ts");
        out.push(format!("{:?}", reader.source_hash(&path).unwrap()));
    }
    let files = reader.graph_files().unwrap().into_iter();
    let files: BTreeSet<_> = files
        .map(|f| (f.path, f.content_hash, f.language, f.size, f.scip_doc_hash))
        .collect();
    out.push(format!("{files:?}"));
    // Words, a part of a name, a typing error and a path.
    for query in ["user", "parse config", "arseCon", "rendr_page", "f3.ts"] {
        let hits = reader.search(reader.view(), query, 10).unwrap();
        out.push(format!("{hits:?}"));
    }
    out
}

/// All tables, also those that the server does not read.
fn rows(client: &mut Client, repository: &str, generation: i64) -> Vec<String> {
    let tables = TABLES.iter().map(|table| {
        let sql = format!(
            "SELECT coalesce(string_agg(x, ' ' ORDER BY x COLLATE \"C\"), '') FROM
             (SELECT (to_jsonb(t)-'repository'-'since'-'until')::text AS x FROM {table} t
              WHERE repository=$1 AND since<=$2 AND until>$2) r"
        );
        let row = client.query_one(&sql, &[&repository, &generation]).unwrap();
        row.get(0)
    });
    tables.collect()
}

/// The local index is the source of all this, so check the full copy as well.
fn same_as_index(copy: &PgReader, path: &Path) {
    let c = AtomicBool::new(false);
    let local = SqliteReader::open(path, copy.view().clone()).unwrap();
    let mut ids = local.ids(&c).unwrap();
    ids.sort();
    assert_eq!(copy.ids(&c).unwrap(), ids);
    assert_eq!(
        copy.nodes(&ids, &c).unwrap(),
        local.nodes(&ids, &c).unwrap()
    );
    for d in [Direction::Incoming, Direction::Outgoing] {
        assert_eq!(
            copy.edges(&ids, d, &c).unwrap(),
            local.edges(&ids, d, &c).unwrap()
        );
    }
}

struct Kept {
    graph: Graph,
    file: PathBuf,
    /// Pinned while the generation was visible.
    reader: PgReader,
    answers: Vec<String>,
    rows: Vec<String>,
    receipt: bool,
    published: bool,
    expected: u64,
}

#[derive(Default)]
struct Repository {
    name: String,
    visible: u64,
    last: u64,
    kept: BTreeMap<u64, Kept>,
}

pub fn run(config: postgres::Config) {
    let number = |name: &str, default| {
        std::env::var(name).map_or(default, |value| value.parse::<u64>().unwrap())
    };
    let steps = number("FREECG_STEPS", 80);
    let seed = number("FREECG_SEED", u64::from(std::process::id()));
    println!("random generations: FREECG_SEED={seed} FREECG_STEPS={steps}");
    let mut chance = Chance(seed);
    let work = PathBuf::from(std::env::var_os("TEST_WORK").unwrap()).join("generations");
    std::fs::create_dir(&work).unwrap();
    let blank = work.join("empty.db");
    empty(&blank);
    let mut client = config.connect(postgres::NoTls).unwrap();
    let database = freecg_postgres::connect::Database::new(config, None).unwrap();
    let store = PgStore::connect(database).unwrap();
    let cancel = AtomicBool::new(false);
    let mut repositories: Vec<_> = ["random a", "random b", "random c"]
        .map(|name| Repository {
            name: name.into(),
            ..Default::default()
        })
        .into();
    let mut done = BTreeMap::<&str, usize>::new();
    for step in 0..steps {
        let index = chance.below(repositories.len());
        let repo = &mut repositories[index];
        let view = |generation| View {
            repository: repo.name.clone(),
            generation,
        };
        let others: Vec<u64> = repo
            .kept
            .keys()
            .copied()
            .filter(|g| *g != repo.visible)
            .collect();
        let action = match chance.below(12) {
            _ if repo.visible == 0 => "publish",
            0..=5 => "publish",
            6 => "repeat",
            7 | 8 => "rollback",
            9 | 10 => "delete",
            _ => "prune",
        };
        match action {
            "publish" => {
                // From the visible graph, or from any other one that is kept.
                let from = match chance.pick(&others) {
                    Some(other) if chance.one_in(4) => other,
                    _ => repo.visible,
                };
                let mut graph = repo
                    .kept
                    .get(&from)
                    .map(|k| k.graph.clone())
                    .unwrap_or_default();
                for _ in 0..if repo.visible == 0 { 40 } else { 1 } {
                    graph.edit(&mut chance);
                }
                let generation = repo.last + 1 + chance.below(3) as u64;
                let file = work.join(format!("{index}-{generation}.db"));
                graph.write(&blank, &file);
                let copy = View {
                    repository: format!("copy of {} {generation}", repo.name),
                    generation: 1,
                };
                publish_sqlite(&mut client, &file, &copy, None, &cancel).unwrap();
                let copy = store.pin(copy).unwrap();
                same_as_index(&copy, &file);
                // A full import has no receipt, and only another follows it.
                let known = repo.kept.get(&repo.visible).is_none_or(|k| k.receipt);
                let receipt = known && !chance.one_in(6);
                let expected = repo.visible;
                let publish = |client: &mut Client, expected: u64, generation| {
                    if receipt {
                        let version = format!("v{}", graph.note);
                        publish_incremental(
                            client,
                            &file,
                            &view(generation),
                            expected,
                            &version,
                            &cancel,
                        )
                        .map(|update| assert!(!update.replay))
                    } else {
                        let expected = (expected > 0).then_some(expected);
                        publish_sqlite(client, &file, &view(generation), expected, &cancel)
                            .map(drop)
                    }
                };
                if repo.last > 0 {
                    // Neither may leave anything behind.
                    let wrong = publish(&mut client, expected + 100, generation + 100);
                    assert_eq!(wrong, Err(Error::Conflict));
                    let used = publish(&mut client, expected, repo.last);
                    assert!(matches!(used, Err(Error::Conflict | Error::WrongView)));
                }
                let stop = AtomicBool::new(false);
                std::thread::scope(|scope| {
                    for kept in repo.kept.values().take(3) {
                        let stop = &stop;
                        scope.spawn(move || loop {
                            assert!(
                                answers(&kept.reader) == kept.answers,
                                "during a publication"
                            );
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                        });
                    }
                    let result = publish(&mut client, expected, generation);
                    stop.store(true, Ordering::Relaxed);
                    result.unwrap();
                });
                let kept = Kept {
                    reader: store.pin(view(generation)).unwrap(),
                    answers: answers(&copy),
                    rows: rows(&mut client, &copy.view().repository, 1),
                    graph,
                    file,
                    receipt,
                    published: true,
                    expected,
                };
                repo.kept.insert(generation, kept);
                (repo.visible, repo.last) = (generation, generation);
            }
            "repeat" => {
                let kept = &repo.kept[&repo.visible];
                if kept.receipt {
                    let version = format!("v{}", kept.graph.note);
                    let again = publish_incremental(
                        &mut client,
                        &kept.file,
                        &view(repo.visible),
                        kept.expected,
                        &version,
                        &cancel,
                    );
                    assert!(again.unwrap().replay);
                }
            }
            "rollback" => {
                let older = repo
                    .kept
                    .iter()
                    .filter(|(g, k)| k.published && **g < repo.visible);
                let older: Vec<u64> = older.map(|(g, _)| *g).collect();
                let Some(target) = chance.pick(&older) else {
                    continue;
                };
                let (from, to) = (repo.visible as i64, target as i64);
                client
                    .execute(
                        "SELECT freecg_rollback_publication($1,$2,$3)",
                        &[&repo.name, &from, &to],
                    )
                    .unwrap();
                repo.kept.get_mut(&repo.visible).unwrap().published = false;
                repo.visible = target;
            }
            "delete" => {
                let Some(target) = chance.pick(&others) else {
                    continue;
                };
                client
                    .execute(
                        "SELECT freecg_delete_generation($1,$2)",
                        &[&repo.name, &(target as i64)],
                    )
                    .unwrap();
                repo.kept.remove(&target);
            }
            _ => {
                let keep = 1 + chance.below(3);
                let published = repo
                    .kept
                    .iter()
                    .rev()
                    .filter(|(g, k)| k.published && **g <= repo.visible);
                let stay: Vec<u64> = published.map(|(g, _)| *g).take(keep).collect();
                let gone = client
                    .query("SELECT freecg_prune($1,$2)", &[&repo.name, &(keep as i32)])
                    .unwrap();
                let gone: Vec<_> = gone.iter().map(|r| r.get::<_, i64>(0) as u64).collect();
                let expected: Vec<_> = repo
                    .kept
                    .keys()
                    .copied()
                    .filter(|g| !stay.contains(g))
                    .collect();
                assert_eq!(gone, expected);
                repo.kept.retain(|g, _| stay.contains(g));
            }
        }
        *done.entry(action).or_default() += 1;
        for repo in &repositories {
            for (generation, kept) in &repo.kept {
                let place = format!(
                    "seed {seed} step {step} {action}: {} {generation}",
                    repo.name
                );
                assert!(
                    answers(&kept.reader) == kept.answers,
                    "answers differ, {place}"
                );
                let now = rows(&mut client, &repo.name, *generation as i64);
                assert!(now == kept.rows, "rows differ, {place}");
            }
            for table in TABLES.iter().chain(&["publication_files"]) {
                let kept: Vec<_> = repo.kept.keys().map(|g| *g as i64).collect();
                let sql = format!(
                    "SELECT count(*) FROM {table} t WHERE repository=$1
                     AND (NOT EXISTS (SELECT 1 FROM unnest($2::bigint[]) g WHERE since<=g AND until>g)
                       OR until<{} AND until>(SELECT max(g) FROM unnest($2::bigint[]) g))",
                    i64::MAX
                );
                let dead: i64 = client.query_one(&sql, &[&repo.name, &kept]).unwrap().get(0);
                assert_eq!(
                    dead, 0,
                    "seed {seed} step {step} {action}: unused or wrongly closed rows in {table}"
                );
            }
        }
    }
    println!("PASS random generations equal full copies {done:?}");
}
