// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Compare every row exposed through the reader against the independent
//! Python export. Run via baseline/check-reader.py after a replay.
use freecg_contracts::{Direction, Edge, Reader};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::atomic::AtomicBool};

fn compare(reader: &dyn Reader, graph: &Value) {
    let cancel = AtomicBool::new(false);
    let nodes = graph["nodes"].as_array().unwrap();
    let ids: Vec<String> = nodes
        .iter()
        .map(|n| n["id"].as_str().unwrap().to_owned())
        .collect();
    let actual = reader.nodes(&ids, &cancel).unwrap();
    assert_eq!(actual.len(), nodes.len());
    for (node, expected) in actual.into_iter().zip(nodes) {
        let n = node.unwrap();
        let mut row: Value = serde_json::from_str(&n.attributes).unwrap();
        for (key, v) in [
            ("id", json!(n.id)),
            ("name", json!(n.name)),
            ("kind", json!(n.kind)),
            ("file_path", json!(n.file)),
            ("start_line", json!(n.line)),
            ("start_column", json!(n.column)),
        ] {
            row[key] = v;
        }
        assert_eq!(&row, expected);
    }
    for direction in [Direction::Incoming, Direction::Outgoing] {
        let mut grouped: HashMap<String, Vec<Edge>> = HashMap::new();
        for e in graph["edges"].as_array().unwrap() {
            let edge = Edge {
                source: e["source"].as_str().unwrap().into(),
                target: e["target"].as_str().unwrap().into(),
                kind: e["kind"].as_str().unwrap().into(),
                line: serde_json::from_value(e["line"].clone()).unwrap(),
                column: serde_json::from_value(e["col"].clone()).unwrap(),
                metadata: serde_json::from_value(e["metadata"].clone()).unwrap(),
                provenance: serde_json::from_value(e["provenance"].clone()).unwrap(),
            };
            grouped
                .entry(direction.endpoints(&edge).0.to_string())
                .or_default()
                .push(edge);
        }
        let actual = reader.edges(&ids, direction, &cancel).unwrap();
        assert_eq!(actual.len(), ids.len());
        for (id, got) in ids.iter().zip(actual) {
            let mut expected = grouped.remove(id).unwrap_or_default();
            direction.sort(&mut expected);
            assert_eq!(got, expected, "{direction:?} {id}");
        }
        assert!(grouped.is_empty());
    }
}

#[test]
#[ignore = "needs baseline/check-reader.py"]
fn upstream() {
    use freecg_contracts::View;
    use freecg_sqlite::{callees, callers, SqliteReader};
    use std::{path::PathBuf, time::Instant};
    let path = PathBuf::from(std::env::var_os("FREECG_DB").unwrap());
    let view = View {
        repository: "fixture".into(),
        generation: 1,
    };
    let start = Instant::now();
    let reader = SqliteReader::open(&path, view.clone()).unwrap();
    let open_us = start.elapsed().as_micros();
    let graph: Value =
        serde_json::from_slice(&std::fs::read(path.with_extension("json")).unwrap()).unwrap();
    let cancel = AtomicBool::new(false);
    let ids = reader.ids(&cancel).unwrap();
    assert_eq!(ids.len(), graph["nodes"].as_array().unwrap().len());
    compare(&reader, &graph);
    let id = |name: &str| {
        graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
    };
    let target = id("target");
    let mut samples = vec![];
    for _ in 0..50 {
        let start = Instant::now();
        let result = callers(&reader, target, 1, &cancel).unwrap();
        samples.push(start.elapsed().as_nanos());
        assert!(result.iter().any(|(n, _)| n.name == "café"));
    }
    println!("open_us={open_us} callers_ns={samples:?}");
    assert!(
        reader.nodes(&["file:old.ts".into()], &cancel).unwrap()[0].is_some()
            == graph["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["name"] == "old.ts")
    );
    let (start, count) = match std::env::var("FREECG_PARITY_FIXTURE").as_deref() {
        Ok("language") => {
            let incoming = callers(&reader, id("double"), 1, &cancel).unwrap();
            assert!(incoming.iter().any(|(n, _)| n.name == "use.luau"));
            let direct = callees(&reader, id("use.luau"), 1, &cancel).unwrap();
            assert!(direct
                .iter()
                .any(|(n, e)| n.name == "math.luau" && e.kind == "imports"));
            assert!(direct
                .iter()
                .any(|(n, e)| n.name == "double" && e.kind == "calls"));
            (id("use.luau"), 2)
        }
        Ok("cycle") => (id("g0_0"), 100),
        _ => panic!("choose a known fixture through baseline/check-reader.py"),
    };
    let expected = callees(&reader, start, 110, &cancel).unwrap();
    assert_eq!(expected.len(), count);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let other = SqliteReader::open(&path, view.clone()).unwrap();
                assert_eq!(callees(&other, start, 110, &cancel).unwrap(), expected);
            });
        }
    });
}
