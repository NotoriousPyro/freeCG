// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Runs `explore` on the reference's own graph, so that a difference can only
//! come from the logic. baseline/mcp_compare.py --shared drives it.
use super::run;
use freecg_overlay::catalog::Catalog;
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf, sync::atomic::AtomicBool, time::Instant};

/// FREECG_SHARED_GRAPH: a copy of .spannercg/spannercg.db. FREECG_SHARED_ROOT:
/// its checkout. FREECG_SHARED_CALLS: a JSON list of arguments.
/// FREECG_SHARED_OUT: where to write [text, milliseconds] for each call.
#[test]
#[ignore = "needs a graph written by the reference"]
fn explores_the_reference_graph() {
    let path = |name: &str| PathBuf::from(env::var_os(name).expect(name));
    let root = path("FREECG_SHARED_ROOT");
    let catalog = Catalog::over(&path("FREECG_SHARED_GRAPH"), &root).unwrap();
    let calls = fs::read(path("FREECG_SHARED_CALLS")).unwrap();
    let calls: Vec<Value> = serde_json::from_slice(&calls).unwrap();
    let read = |file: &str| {
        let bytes = fs::read(root.join(file)).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    let cancel = AtomicBool::new(false);
    let ask = |args: &Value| match run(&catalog, &read, &|| None, args, 25_000, &cancel) {
        Ok(text) => text,
        Err(_) => "failed".into(),
    };
    ask(&json!({"query": "warm"}));
    let mut out = Vec::new();
    for args in &calls {
        let start = Instant::now();
        let text = ask(args);
        out.push(json!([text, start.elapsed().as_secs_f64() * 1000.0]));
    }
    assert!(run(
        &catalog,
        &read,
        &|| None,
        &calls[0],
        25_000,
        &AtomicBool::new(true)
    )
    .is_err());
    fs::write(path("FREECG_SHARED_OUT"), json!(out).to_string()).unwrap();
}
