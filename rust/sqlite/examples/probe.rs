// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::View;
use freecg_sqlite::{callers, SqliteReader};
use std::{sync::atomic::AtomicBool, time::Instant};
fn main() {
    let args: Vec<_> = std::env::args().collect();
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    let db = SqliteReader::open(
        &args[1],
        View {
            repository: "fixture".into(),
            generation: 1,
        },
    )
    .unwrap();
    let open_ns = start.elapsed().as_nanos();
    let mut samples = Vec::new();
    for _ in 0..101 {
        let start = Instant::now();
        let result = callers(&db, &args[2], 1, &cancel).unwrap();
        samples.push(start.elapsed().as_nanos());
        assert_eq!(
            result
                .iter()
                .map(|(n, _)| n.name.as_str())
                .collect::<Vec<_>>(),
            ["café", "caller.ts"]
        );
    }
    println!(
        "{}",
        serde_json::json!({"open_ns":open_ns,"callers_ns":samples})
    );
    // Hold the pinned connection until the parent samples private bytes.
    std::io::stdin().read_line(&mut String::new()).unwrap();
}
