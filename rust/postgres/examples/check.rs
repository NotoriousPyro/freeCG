// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

#[path = "generations/mod.rs"]
mod generations;
#[path = "../src/queries.rs"]
mod queries;
use freecg_contracts::{Direction, Reader, Search, View};
use freecg_postgres::PgReader;
use freecg_sqlite::SqliteReader;
use std::sync::atomic::AtomicBool;

fn compare(pg: &PgReader, file: &str) {
    let c = AtomicBool::new(false);
    let local = SqliteReader::open(file, pg.view().clone()).unwrap();
    let mut ids = local.ids(&c).unwrap();
    let mut remote = pg.ids(&c).unwrap();
    ids.sort();
    remote.sort();
    assert_eq!(ids, remote);
    ids.extend([ids[0].clone(), "absent".into()]);
    for batch in ids.chunks(512) {
        let a = local.nodes(batch, &c).unwrap();
        let b = pg.nodes(batch, &c).unwrap();
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x, y);
        }
        for d in [Direction::Incoming, Direction::Outgoing] {
            let a = local.edges(batch, d, &c).unwrap();
            let b = pg.edges(batch, d, &c).unwrap();
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(&b) {
                assert_eq!(x, y);
            }
        }
    }
    println!("PASS {}", file);
}
fn main() {
    let mut config = postgres::Config::new();
    config
        .host("127.0.0.1")
        .port(std::env::var("TEST_PORT").unwrap().parse().unwrap())
        .user("postgres")
        .dbname("postgres")
        .password(std::env::var("TEST_PW").unwrap());
    let mut client = config.connect(postgres::NoTls).unwrap();
    let view = |repo: &str, generation| View {
        repository: repo.into(),
        generation,
    };
    use freecg_contracts::Error;
    use freecg_postgres::import::publish_incremental;
    let ci = |db: &mut postgres::Client, phase: &str, n: u64, prev: u64| {
        publish_incremental(
            db,
            format!("baseline/evidence/0-{phase}.db"),
            &view("ci", n),
            prev,
            "kernel-v1",
            &AtomicBool::new(false),
        )
    };
    if std::env::args().any(|a| a == "--generations") {
        return generations::run(config);
    }
    if std::env::args().any(|a| a == "--import") {
        use freecg_postgres::import::publish_sqlite;
        let cancel = AtomicBool::new(false);
        let first = "baseline/evidence/0-initial.db";
        let edited = "baseline/evidence/0-sync.db";
        let started = std::time::Instant::now();
        let stats = publish_sqlite(&mut client, first, &view("native", 1), None, &cancel).unwrap();
        println!("native import {stats:?} {:?}", started.elapsed());
        assert!(stats["name_segment_vocab"] > 0);
        let before = PgReader::open(config.clone(), view("native", 1)).unwrap();
        assert_eq!(
            publish_sqlite(&mut client, edited, &view("native", 2), Some(99), &cancel),
            Err(freecg_contracts::Error::Conflict)
        );
        assert_eq!(
            client
                .query_one(
                    "SELECT count(*) FROM generations WHERE repository='native'",
                    &[]
                )
                .unwrap()
                .get::<_, i64>(0),
            1
        );
        publish_sqlite(&mut client, edited, &view("native", 2), Some(1), &cancel).unwrap();
        compare(&before, first);
        let stats = publish_sqlite(
            &mut client,
            "baseline/language/0-initial.db",
            &view("native2", 1),
            None,
            &cancel,
        )
        .unwrap();
        assert_eq!(stats["unresolved_refs"], 3);
        assert!(!ci(&mut client, "initial", 1, 0).unwrap().replay);
        let old = PgReader::open(config.clone(), view("ci", 1)).unwrap();
        client
            .batch_execute(
                "CREATE SEQUENCE fault_marker; CREATE FUNCTION fail_update() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN PERFORM nextval('fault_marker'); RAISE EXCEPTION 'test fault before pointer update'; END $$;
        CREATE TRIGGER test_fault BEFORE UPDATE ON publications FOR EACH ROW
        WHEN (NEW.repository='ci') EXECUTE FUNCTION fail_update();",
            )
            .unwrap();
        let err = ci(&mut client, "sync", 2, 1).unwrap_err();
        assert!(matches!(err, Error::Storage(_)));
        // Sequence advances survive rollback, proving the failure reached the trigger.
        assert!(client
            .query_one("SELECT is_called FROM fault_marker", &[])
            .unwrap()
            .get::<_, bool>(0));
        client
            .batch_execute("DROP TRIGGER test_fault ON publications; DROP FUNCTION fail_update(); DROP SEQUENCE fault_marker;")
            .unwrap();
        assert_eq!(
            client
                .query_one("SELECT freecg_visible('ci')", &[])
                .unwrap()
                .get::<_, i64>(0),
            1
        );
        for table in ["generations", "publication_receipts"] {
            assert_eq!(
                client
                    .query_one(
                        &format!("SELECT count(*) FROM {table} WHERE repository='ci'"),
                        &[]
                    )
                    .unwrap()
                    .get::<_, i64>(0),
                1
            );
        }
        let start = std::time::Instant::now();
        let result = std::thread::scope(|scope| {
            let reader = scope.spawn(|| compare(&old, first));
            let result = ci(&mut client, "sync", 2, 1).unwrap();
            reader.join().unwrap();
            result
        });
        println!("incremental {result:?} {:?}", start.elapsed());
        assert!(result.reused_nodes > 0 && result.reused_edges > 0);
        assert!(result.plan.reresolve.contains(&"caller.ts".to_owned()));
        assert!(result.plan.deleted.contains(&"old.ts".to_owned()));
        compare(&old, first);
        return;
    }
    assert!(ci(&mut client, "sync", 2, 1).unwrap().replay);
    for (phase, n, prev) in [("initial", 2, 1), ("initial", 1, 0), ("sync", 3, 1)] {
        assert!(matches!(
            ci(&mut client, phase, n, prev),
            Err(Error::Conflict)
        ));
    }
    let temp = std::path::PathBuf::from(std::env::var_os("TEST_WORK").unwrap()).join("modified.db");
    std::fs::copy("baseline/evidence/0-sync.db", &temp).unwrap();
    let altered = rusqlite::Connection::open(&temp).unwrap();
    assert_eq!(
        altered
            .execute(
                "DELETE FROM edges WHERE rowid=(SELECT min(rowid) FROM edges WHERE source='file:caller.ts')",
                []
            )
            .unwrap(),
        1
    );
    drop(altered);
    assert!(matches!(
        publish_incremental(
            &mut client,
            &temp,
            &view("ci", 2),
            1,
            "kernel-v1",
            &AtomicBool::new(false)
        ),
        Err(Error::Conflict)
    ));
    let altered = rusqlite::Connection::open(&temp).unwrap();
    altered.execute_batch("UPDATE files SET scip_doc_hash='test-doc' WHERE path='target.ts';
        INSERT INTO scip_defs VALUES ('target.ts','example symbol','file:target.ts','file');
        INSERT INTO scip_ext_refs VALUES ('caller.ts','example symbol','file:caller.ts','calls',2,3);
        INSERT INTO unresolved_refs(from_node_id,reference_name,reference_kind,line,col,file_path,status,name_tail)
          VALUES('file:caller.ts','missing','calls',3,0,'caller.ts','failed','missing');").unwrap();
    drop(altered);
    let result = publish_incremental(
        &mut client,
        &temp,
        &view("ci", 3),
        2,
        "kernel-v1",
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result.plan.changed, ["target.ts"]);
    assert!(result.plan.reresolve.contains(&"caller.ts".to_owned()));
    compare(
        &PgReader::open(config.clone(), view("ci", 3)).unwrap(),
        temp.to_str().unwrap(),
    );
    let row=client.query_one("SELECT d.symbol_full,r.occ_count,u.name_tail FROM scip_defs d
      JOIN scip_ext_refs r USING(repository,since,symbol_full)
      JOIN unresolved_refs u ON u.repository=r.repository AND u.since=r.since AND u.from_node_id=r.node_id
      WHERE d.repository='ci' AND d.since=3 AND u.status='failed'",&[]).unwrap();
    assert_eq!(row.get::<_, String>(0), "example symbol");
    assert_eq!(row.get::<_, i64>(1), 3);
    assert_eq!(row.get::<_, String>(2), "missing");
    client
        .execute("SELECT freecg_rollback_publication('ci',3,2)", &[])
        .unwrap();
    println!("PASS SCIP rows, failed reference and altered graph");
    let current = PgReader::open(config.clone(), view("ci", 2)).unwrap();
    compare(&current, "baseline/evidence/0-sync.db");
    compare(&current, "baseline/evidence/0-fresh.db");
    client
        .execute("SELECT freecg_rollback_publication('ci',2,1)", &[])
        .unwrap();
    assert!(ci(&mut client, "initial", 1, 0).unwrap().replay);
    assert!(matches!(
        ci(&mut client, "sync", 2, 1),
        Err(Error::Conflict)
    ));
    compare(&current, "baseline/evidence/0-sync.db");
    println!("PASS durable CI replay, conflict, clean graph and rollback");
    let rows = |client: &mut postgres::Client, generation: i64| -> i64 {
        let sql = "SELECT (SELECT count(*) FROM nodes WHERE repository='ci' AND since=$1)
            + (SELECT count(*) FROM publication_receipts WHERE repository='ci' AND generation=$1)";
        client.query_one(sql, &[&generation]).unwrap().get(0)
    };
    assert!(client
        .execute("SELECT freecg_delete_generation('ci',1)", &[])
        .is_err());
    assert!(rows(&mut client, 1) > 0 && rows(&mut client, 2) > 0);
    let pruned: Vec<i64> = client
        .query("SELECT freecg_prune('ci',1)", &[])
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(pruned, [2, 3]);
    assert_eq!((rows(&mut client, 2), rows(&mut client, 3)), (0, 0));
    assert!(client
        .query("SELECT freecg_prune('ci',1)", &[])
        .unwrap()
        .is_empty());
    // The visible generation is intact and the spent numbers stay spent.
    compare(
        &PgReader::open(config.clone(), view("ci", 1)).unwrap(),
        "baseline/evidence/0-initial.db",
    );
    assert!(ci(&mut client, "initial", 1, 0).unwrap().replay);
    assert!(matches!(
        ci(&mut client, "sync", 2, 1),
        Err(Error::Conflict)
    ));
    println!("PASS deletion of old generations");
    let active: i64 = client
        .query_one("SELECT freecg_visible('one')", &[])
        .unwrap()
        .get(0);
    let db = rusqlite::Connection::open_with_flags(
        "baseline/evidence/0-sync.db",
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut query = db
        .prepare("SELECT path,modified_at FROM files ORDER BY path")
        .unwrap();
    let times = query
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let pg_times=client.query("SELECT path,modified_at FROM files WHERE repository='native' AND since<=2 AND until>2 ORDER BY path COLLATE \"C\"",&[]).unwrap().iter().map(|r|(r.get::<_,String>(0),r.get::<_,f64>(1))).collect::<Vec<_>>();
    assert_eq!(times, pg_times);
    assert!(freecg_postgres::discover(&mut client, &[])
        .unwrap()
        .is_empty());
    let allowed = ["native2", "absent", "native", "native"].map(String::from);
    let (visible, times): (Vec<_>, Vec<_>) = freecg_postgres::discover(&mut client, &allowed)
        .unwrap()
        .into_iter()
        .unzip();
    assert_eq!(visible, [view("native", 2), view("native2", 1)]);
    assert!(times.iter().all(|time| *time > 1_700_000_000_000));
    for (label, sql) in [
        ("nodes", queries::nodes(true)),
        ("incoming", queries::edges("target", true)),
        ("outgoing", queries::edges("source", true)),
    ] {
        let plan = client
            .query(
                &format!("EXPLAIN (ANALYZE, BUFFERS) {sql}"),
                &[&"native", &2_i64, &vec!["file:target.ts"]],
            )
            .unwrap();
        for row in plan {
            let line: String = row.get(0);
            if line.contains("Scan") {
                println!("plan {label} {line}");
            }
        }
    }
    let native = PgReader::open(config.clone(), view("native", 2)).unwrap();
    let other = PgReader::open(config.clone(), view("native2", 1)).unwrap();
    compare(&native, "baseline/evidence/0-sync.db");
    compare(&other, "baseline/language/0-initial.db");
    let sqlite = SqliteReader::open("baseline/evidence/0-sync.db", native.view().clone()).unwrap();
    let cases: serde_json::Value =
        serde_json::from_slice(&std::fs::read("baseline/search.json").unwrap()).unwrap();
    for (q, want) in cases.as_object().unwrap() {
        let search = |reader: &dyn Search| {
            reader
                .search(native.view(), q, 10)
                .unwrap()
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        let local = search(&sqlite);
        let remote = search(&native);
        let oracle: Vec<String> = serde_json::from_value(want.clone()).unwrap();
        println!(
            "search {q} {} local={} pg={} same={}",
            oracle.len(),
            local == oracle,
            remote == oracle,
            local == remote
        );
        if remote != local {
            println!("different {q}: {remote:?}");
        }
        match q.as_str() {
            "hub" | "isolated" => {
                assert_eq!(local, remote);
                assert_eq!(remote.len(), 10);
                let nodes = native.nodes(&remote, &AtomicBool::new(false)).unwrap();
                assert!(nodes.into_iter().all(|n| n.unwrap().name.starts_with(q)));
            }
            "cafe" | "caf\u{e9}" => {
                assert_eq!(local, oracle);
                assert_eq!(remote, oracle[..1]);
            }
            "target caller" => {
                assert_eq!(local, oracle);
                let mut expected = oracle;
                expected.swap(1, 2);
                assert_eq!(remote, expected);
            }
            _ => {
                assert_eq!(local, oracle);
                assert_eq!(remote, oracle);
            }
        }
    }
    let pinned = PgReader::open(config.clone(), view("one", active as u64)).unwrap();
    let second = PgReader::open(config.clone(), view("two", 1)).unwrap();
    let results = pinned.search(pinned.view(), "target", 10).unwrap();
    let ids = results.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let names = pinned
        .nodes(&ids, &AtomicBool::new(false))
        .unwrap()
        .into_iter()
        .map(|n| n.unwrap().name)
        .collect::<Vec<_>>();
    assert_eq!(names, ["target", "target.ts", "./target"]);
    assert_eq!(
        pinned
            .search(pinned.view(), "targ", 3)
            .unwrap()
            .iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        ids.iter().collect::<Vec<_>>()
    );
    println!("ranked target {results:?}");
    assert!(pinned.search(second.view(), "target", 10).is_err());
    client
        .execute("SELECT freecg_rollback_publication('one',$1,1)", &[&active])
        .unwrap();
    let restored = PgReader::open(config, view("one", 1)).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| compare(&pinned, "baseline/evidence/0-sync.db"));
        s.spawn(|| compare(&second, "baseline/language/0-initial.db"));
        s.spawn(|| compare(&restored, "baseline/evidence/0-initial.db"));
    });
}
