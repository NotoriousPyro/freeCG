// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::{Direction, Edge, Error, Reader};
use freecg_overlay::checkout::{Checkout, Snapshot};
use freecg_sqlite::SqliteReader;
use std::{path::Path, sync::atomic::AtomicBool};

/// A use of a type or function outside a call. The TypeScript reference does
/// not record these, and they carry no refName.
fn added(edge: &Edge) -> bool {
    let metadata = edge.metadata.as_deref().unwrap_or("{}");
    let metadata: serde_json::Value = serde_json::from_str(metadata).unwrap();
    let has = |key| !metadata[key].is_null();
    has("resolvedBy") && has("confidence") && !has("refName")
}

fn compare(s: &Snapshot, path: &Path) {
    let cancel = AtomicBool::new(false);
    let reader = s.reader();
    let fresh = SqliteReader::open(path, reader.view().clone()).unwrap();
    let mut ids = fresh.ids(&cancel).unwrap();
    ids.sort();
    assert_eq!(s.ids(&cancel).unwrap(), ids);
    ids.extend([
        "missing".to_owned(),
        "file:old.ts".to_owned(),
        "file:target.ts".to_owned(),
    ]);
    for batch in ids.chunks(64) {
        for (a, b) in reader
            .nodes(batch, &cancel)
            .unwrap()
            .iter()
            .zip(fresh.nodes(batch, &cancel).unwrap())
        {
            assert_eq!(a, &b);
        }
        for d in [Direction::Incoming, Direction::Outgoing] {
            for (a, b) in reader
                .edges(batch, d, &cancel)
                .unwrap()
                .iter()
                .zip(fresh.edges(batch, d, &cancel).unwrap())
            {
                let known: Vec<_> = a.iter().filter(|e| !added(e)).collect();
                assert_eq!(known, b.iter().collect::<Vec<_>>());
            }
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let root = Path::new(&args[1]);
    let side = &args[2];
    let cancel = AtomicBool::new(false);
    let main = root.join("main");
    let cache = root.join("cache");
    let repo = root.join(side);
    let config = serde_json::json!({"kernel":freecg_contracts::NATIVE_SCOPE});
    let (pin, parsed) = freecg_overlay::checkout::bootstrap(
        &cache,
        &main,
        &root.join("native.db"),
        &config,
        &cancel,
    )
    .unwrap();
    assert_eq!(parsed, if args[3] == "prime" { 4 } else { 0 });
    assert_eq!(pin.files.len(), 4);
    let workspace = Checkout::open(&cache, &repo, &main, &config).unwrap();
    let phase = args[3].as_str();
    if phase == "path" {
        println!("{}", workspace.path().display());
        return;
    }
    if phase == "prime" {
        assert_eq!(workspace.prime(&cancel).unwrap(), 0);
        return;
    }
    if phase == "unsupported" {
        assert!(matches!(workspace.sync(&cancel), Err(Error::Unsupported)));
        return;
    }
    if phase == "damage" {
        let db = rusqlite::Connection::open(workspace.path()).unwrap();
        assert!(
            db.execute("UPDATE delta SET value='null' WHERE slot=0", [])
                .unwrap()
                > 0
        );
    }
    let snapshot = workspace.sync(&cancel).unwrap();
    println!(
        "{side} {phase} parsed={} reused={} changed={:?}",
        snapshot.parsed, snapshot.reused, snapshot.changed
    );
    assert_eq!(snapshot.volatile, phase == "volatile");
    match phase {
        "clean" => {
            assert!(snapshot.changed.is_empty());
            assert_eq!(snapshot.reader().view().generation, 1);
        }
        "edited" => {
            assert!(!snapshot.reused);
            assert_eq!(snapshot.parsed, if side == "left" { 1 } else { 2 });
        }
        // A commit of the edits in view keeps the view.
        "restart" | "branch" => assert!(snapshot.reused),
        "volatile" | "damage" => assert!(!snapshot.reused),
        "pinned" => {
            let extra = repo.join("extra.ts");
            let mut file = std::fs::File::create_new(&extra).unwrap();
            std::io::Write::write_all(&mut file, b"export function extra(){}").unwrap();
            drop(file);
            let changed = workspace.sync(&cancel).unwrap();
            assert_eq!(changed.parsed, 1);
            assert_ne!(changed.reader().view(), snapshot.reader().view());
            assert!(changed
                .ids(&cancel)
                .unwrap()
                .contains(&"file:extra.ts".to_owned()));
            assert!(!snapshot
                .ids(&cancel)
                .unwrap()
                .contains(&"file:extra.ts".to_owned()));
            std::fs::remove_file(extra).unwrap();
            let restored = workspace.sync(&cancel).unwrap();
            assert_eq!(restored.parsed, 0);
            assert_eq!(restored.reader().view(), snapshot.reader().view());
        }
        _ => panic!("unknown phase"),
    }
    if phase != "edited" {
        assert_eq!(snapshot.parsed, 0);
    }
    let oracle = if phase == "clean" {
        root.join("base.db")
    } else {
        root.join(format!("{side}-fresh.db"))
    };
    compare(&snapshot, &oracle);
}
