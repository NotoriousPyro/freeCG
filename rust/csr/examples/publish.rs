// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Publish a validated file under a fresh generation name. One writer per repo.
use freecg_contracts::{Reader, View};
use freecg_csr::Csr;
use freecg_sqlite::SqliteReader;
use std::{fs, path::PathBuf, sync::atomic::AtomicBool};

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let dir = PathBuf::from(&args[1]);
    let generation = args[2].parse().unwrap();
    let view = View {
        repository: "fixture".into(),
        generation,
    };
    let cancel = AtomicBool::new(false);
    let path = dir.join(format!("{generation}.csr"));
    let pointer = dir.join("current");
    if let Some(db) = args.get(3) {
        let source = SqliteReader::open(db, view.clone()).unwrap();
        let ids = source.ids(&cancel).unwrap();
        let snapshot = Csr::build(&source, &ids, &cancel).unwrap();
        let staging = dir.join("building");
        assert!(!path.exists());
        snapshot.save(&staging).unwrap();
        Csr::load(&staging, &view).unwrap();
        fs::rename(staging, &path).unwrap();
        let next = dir.join("current.next");
        fs::write(&next, generation.to_string()).unwrap();
        fs::rename(next, &pointer).unwrap();
    }
    let pinned = fs::read_to_string(pointer).unwrap();
    assert_eq!(pinned, generation.to_string());
    let reader = Csr::load(dir.join(format!("{pinned}.csr")), &view).unwrap();
    let nodes = reader
        .nodes(&["file:old.ts".into(), "file:added.ts".into()], &cancel)
        .unwrap();
    println!(
        "{} {} {}",
        generation,
        nodes[0].is_some(),
        nodes[1].is_some()
    );
}
