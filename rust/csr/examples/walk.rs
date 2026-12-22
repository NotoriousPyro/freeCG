// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::{Direction, Reader, View};
use freecg_csr::Csr;
use freecg_sqlite::{callees, callers, SqliteReader};
use serde_json::json;
use std::{sync::atomic::AtomicBool, time::Instant};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let view = View {
        repository: "fixture".into(),
        generation: 1,
    };
    let db = SqliteReader::open(&args[1], view.clone()).unwrap();
    let c = AtomicBool::new(false);
    let start = Instant::now();
    let ids = db.ids(&c).unwrap();
    let csr = Csr::build(&db, &ids, &c).unwrap();
    let build = start.elapsed().as_nanos();
    let start = Instant::now();
    csr.save(&args[2]).unwrap();
    let save = start.elapsed().as_nanos();
    drop(csr);
    let start = Instant::now();
    let snapshot = Csr::load(&args[2], &view).unwrap();
    let load = start.elapsed().as_nanos();
    for batch in ids.chunks(128) {
        assert_eq!(db.nodes(batch, &c), snapshot.nodes(batch, &c));
        for d in [Direction::Outgoing, Direction::Incoming] {
            assert_eq!(
                db.edges(batch, d, &c).unwrap(),
                snapshot.edges(batch, d, &c).unwrap()
            );
        }
    }
    let mut results = vec![];
    for (i, (id, depth)) in args[3..].iter().zip([1, 1, 12, 110, 1]).enumerate() {
        let mut direct = vec![];
        let mut fast = vec![];
        let walk = |r: &dyn Reader, times: &mut Vec<u128>| {
            let now = Instant::now();
            let rows = if i < 2 {
                callers(r, id, depth, &c)
            } else {
                callees(r, id, depth, &c)
            }
            .unwrap();
            times.push(now.elapsed().as_nanos());
            rows
        };
        let mut signature = vec![];
        for round in 0..101 {
            let (a, b) = if round % 2 == 0 {
                (walk(&db, &mut direct), walk(&snapshot, &mut fast))
            } else {
                let b = walk(&snapshot, &mut fast);
                (walk(&db, &mut direct), b)
            };
            assert_eq!(a, b);
            if round == 0 {
                signature = a
                    .iter()
                    .map(|(n, e)| json!([n.id, e.kind, e.line, e.column]))
                    .collect();
            }
        }
        results.push(json!({"direct":direct,"fast":fast,"signature":signature}));
    }
    println!(
        "{}",
        json!({"build":build,"save":save,"load":load,"results":results})
    );
    std::io::stdin().read_line(&mut String::new()).unwrap();
}
