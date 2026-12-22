// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::{Direction, Reader, View};
use freecg_overlay::{derive, OverlayReader};
use freecg_sqlite::SqliteReader;
use freecg_worktrees::{discover, Status};
use std::{path::PathBuf, sync::atomic::AtomicBool};
fn main() {
    let dir = PathBuf::from(std::env::args_os().nth(1).unwrap());
    let read =
        |name: &str| discover(dir.join(name), &serde_json::json!({"kernel":"wasm"})).unwrap();
    let a = read("left");
    let b = read("right");
    assert_eq!(a.key, b.key);
    assert_eq!((a.status, b.status), (Status::Stable, Status::Stable));
    assert_ne!(a.admin_dir, b.admin_dir);
    let view = |generation| View {
        repository: a.key.fingerprint(),
        generation,
    };
    let c = AtomicBool::new(false);
    let cache = dir.join("cache");
    let main = read("main");
    let pinned = freecg_worktrees::cache::pin(&cache, &main)
        .unwrap()
        .unwrap_or_else(|| {
            let source = dir.join("base.db");
            let conn = rusqlite::Connection::open_with_flags(
                &source,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let manifest = conn
                .prepare("SELECT path,content_hash FROM files")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .collect::<rusqlite::Result<freecg_worktrees::cache::Inventory>>()
                .unwrap();
            drop(conn);
            let paths = std::fs::read_dir(&main.checkout_root)
                .unwrap()
                .map(|f| PathBuf::from(f.unwrap().file_name()))
                .filter(|p| p.extension().is_some_and(|x| x == "ts"))
                .collect::<Vec<_>>();
            assert!(
                freecg_worktrees::matches_baseline(&main, &main.key, &manifest, &paths).unwrap()
            );
            freecg_worktrees::cache::publish(&cache, &main, &manifest, &source).unwrap()
        });
    let base = SqliteReader::open(pinned.path(), view(1)).unwrap();
    let base_ids = base.ids(&c).unwrap();
    if std::env::args().nth(2).is_some() {
        let manifest = &pinned.files;
        let key = read("main").key;
        for checkout in [a.clone(), b.clone()] {
            let shared = freecg_worktrees::cache::pin(&cache, &checkout)
                .unwrap()
                .unwrap();
            assert_eq!(shared.path(), pinned.path());
            let files = freecg_worktrees::inventory::scan(&checkout, &c).unwrap();
            let matched = checkout.key == key && &files == manifest;
            assert_eq!(
                matched,
                checkout.checkout_root.ends_with("right")
                    || std::env::args().nth(2).unwrap() == "clean"
            );
            if matched {
                assert!(base.nodes(&["file:target.ts".into()], &c).unwrap()[0].is_some());
            }
        }
        println!(
            "PASS checkout inventory {}",
            std::env::args().nth(2).unwrap()
        );
        return;
    }
    let run = |name: &str, generation: u64| {
        let edited = SqliteReader::open(dir.join(format!("{name}.db")), view(generation)).unwrap();
        let ids = edited.ids(&c).unwrap();
        let path = dir.join(format!("{name}.delta"));
        let pin = |file| {
            let conn = rusqlite::Connection::open_with_flags(
                dir.join(file),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            conn.execute_batch("BEGIN; SELECT 1 FROM nodes LIMIT 1")
                .unwrap();
            conn
        };
        let changed = ["target.ts".into(), "old.ts".into(), "moved.ts".into()];
        let plan = freecg_overlay::invalidation::plan(
            &pin("base.db".to_owned()),
            &pin(format!("{name}.db")),
            &changed,
            &[],
            &c,
        )
        .unwrap();
        let stats = derive(&path, &base, &edited, &plan.before, &plan.after, &c).unwrap();
        let full = derive(
            dir.join(format!("{name}.oracle")),
            &base,
            &edited,
            &base_ids,
            &ids,
            &c,
        )
        .unwrap();
        assert_eq!(stats, full);
        assert!(plan.before.len() < base_ids.len());
        println!(
            "{name} compared {} of {} base nodes",
            plan.before.len(),
            base_ids.len()
        );
        drop(edited);
        let private = OverlayReader::open(&path, &base, &view(generation)).unwrap();
        assert!(OverlayReader::open(&path, &base, &view(5 - generation)).is_err());
        let fresh =
            SqliteReader::open(dir.join(format!("{name}-fresh.db")), view(generation)).unwrap();
        let mut all = base_ids.clone();
        all.extend(ids);
        all.extend(fresh.ids(&c).unwrap());
        all.sort();
        all.dedup();
        for batch in all.chunks(128) {
            assert_eq!(
                private.nodes(batch, &c).unwrap(),
                fresh.nodes(batch, &c).unwrap()
            );
            for d in [Direction::Incoming, Direction::Outgoing] {
                assert_eq!(
                    private.edges(batch, d, &c).unwrap(),
                    fresh.edges(batch, d, &c).unwrap()
                );
            }
        }
        println!("{name} {stats:?} bytes={}", path.metadata().unwrap().len());
    };
    std::thread::scope(|s| {
        s.spawn(|| run("left", 2));
        s.spawn(|| run("right", 3));
    });
}
