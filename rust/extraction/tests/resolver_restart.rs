// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_extraction::files::Files;
use freecg_extraction::value::{json, Value};
use freecg_extraction::{extract, resolve::resolve};
use std::collections::BTreeMap;

type Sources = BTreeMap<String, String>;

const CALLER: &str =
    "import { target } from './target';\nfunction run() {\n  return target() + target();\n}";
const EXPORT: &str = "export function target() { return 1; }";

fn decode(path: &str, source: &str) -> Value {
    extract(path, "typescript", source).unwrap_or_else(|err| panic!("{path}: {err}"))
}

fn rebuild(sources: &Sources) -> Files {
    sources
        .iter()
        .map(|(path, source)| (path.clone(), decode(path, source)))
        .collect()
}

// Only extraction is incremental. Resolution currently consumes a whole snapshot.
#[derive(Default)]
struct Snapshot {
    sources: Sources,
    files: Files,
}

impl Snapshot {
    fn put(&mut self, path: &str, source: &str) {
        self.sources.insert(path.into(), source.into());
        self.files.insert(path.into(), decode(path, source));
    }

    fn remove(&mut self, path: &str) -> String {
        self.files.remove(path);
        self.sources.remove(path).unwrap()
    }

    fn restart(self) -> Self {
        let bytes = serde_json::to_vec(&self.sources).unwrap();
        drop(self);
        let sources = serde_json::from_slice(&bytes).unwrap();
        let files = rebuild(&sources);
        Self { sources, files }
    }

    fn check(&self, stage: &str, module: &str, target: Option<&str>) {
        let fresh = rebuild(&self.sources);
        let actual = resolve(&self.files);
        assert_eq!(actual, resolve(&fresh), "{stage}");
        // Decoded nodes carry wall-clock updatedAt values. Compare the
        // inventory separately and leave the resolution comparison exact.
        assert!(self.files.keys().eq(fresh.keys()), "{stage}");

        let caller = &self.files["caller.ts"];
        let binding = node_id(caller, "import", module);
        // The module specifier points to the caller's import node even when
        // the exported symbol is missing or a directory competes with the file.
        assert_eq!(
            actual.edges.len(),
            if target.is_some() { 4 } else { 1 },
            "{stage}"
        );
        let spec = &actual.edges[0];
        assert_eq!(spec["target"], binding, "{stage}");
        assert_eq!(spec["metadata"]["refName"], module, "{stage}");
        assert_eq!(spec["metadata"]["resolvedBy"], "qualified-name", "{stage}");

        let sites = [("imports", 1, 9), ("calls", 3, 9), ("calls", 3, 20)];
        if let Some(path) = target {
            assert!(actual.unresolved.is_empty(), "{stage}");
            let id = node_id(&self.files[path], "function", "target");
            let run = node_id(caller, "function", "run");
            for (edge, (kind, line, column)) in actual.edges[1..].iter().zip(sites) {
                assert_eq!(edge["target"], id, "{stage}");
                assert_eq!(edge["kind"], kind, "{stage}");
                assert_eq!(edge["line"], line, "{stage}");
                assert_eq!(edge["column"], column, "{stage}");
                assert_eq!(
                    edge["metadata"],
                    json!({"confidence": 0.9, "resolvedBy": "import", "refName": "target"}),
                    "{stage}"
                );
                if kind == "calls" {
                    assert_eq!(edge["source"], run, "{stage}");
                }
            }
        } else {
            assert_eq!(actual.unresolved.len(), 1, "{stage}");
            let pending = &actual.unresolved["caller.ts"];
            assert_eq!(pending.len(), sites.len(), "{stage}");
            for (site, (kind, line, column)) in pending.iter().zip(sites) {
                assert_eq!(site["referenceName"], "target", "{stage}");
                assert_eq!(site["referenceKind"], kind, "{stage}");
                assert_eq!(site["line"], line, "{stage}");
                assert_eq!(site["column"], column, "{stage}");
            }
        }
    }
}

fn node_id<'a>(file: &'a Value, kind: &str, name: &str) -> &'a str {
    let mut matches = file["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["kind"] == kind && node["name"] == name);
    let node = matches
        .next()
        .unwrap_or_else(|| panic!("missing {kind} {name}"));
    assert!(matches.next().is_none(), "duplicate {kind} {name}");
    node["id"].as_str().unwrap()
}

#[test]
fn edits_and_source_only_restart_match_clean_extraction() {
    let mut state = Snapshot::default();
    state.put("caller.ts", CALLER);
    state.put("target.ts", EXPORT);
    state.check("initial", "./target", Some("target.ts"));

    state.put("target.ts", "function target() { return 2; }");
    state.check("export removed", "./target", None);
    state.put("target.ts", &format!("\n{EXPORT}"));
    state.check("export restored", "./target", Some("target.ts"));

    state.put("target/index.ts", EXPORT);
    state.check("file shadows index", "./target", Some("target.ts"));
    let before = resolve(&state.files);
    let mut state = state.restart();
    assert_eq!(resolve(&state.files), before);
    state.check("restarted", "./target", Some("target.ts"));

    state.remove("target.ts");
    state.check("index survives", "./target", Some("target/index.ts"));
    let moved = state.remove("target/index.ts");
    state.put("moved.ts", &moved);
    state.check("stale import", "./target", None);
    state.put("caller.ts", &CALLER.replace("./target", "./moved"));
    state.check("updated import", "./moved", Some("moved.ts"));
    state.remove("moved.ts");
    state.check("last target deleted", "./moved", None);
}
