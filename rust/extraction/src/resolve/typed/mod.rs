// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Kotlin, Swift and Dart bare calls to top-level functions.
//!
//! Kotlin looks in the caller's file and declared package. Swift has no module
//! names in the graph, so only files in the same directory count as peers. Dart
//! stays in the caller's file, because other libraries need import evidence.
//!
//! The kernels write `this.f()` and `a.b.f()` as a bare `f`. Any accessible
//! member with the called name therefore makes the site uncertain. Locals and
//! Kotlin or Swift parameters have no nodes, so they cannot be detected here
//! unless the site is marked `parameterCall`.

use super::{identifier, nodes, ranking, reachable, Files, Hit, Names};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// Declared Kotlin package. `None` is the default package.
fn package(file: &Value) -> Option<&str> {
    nodes(file)
        .find(|n| n["kind"] == "namespace")
        .and_then(|n| n["name"].as_str())
}

fn top_level(files: &Files, language: &str, node: &Value, name: &str) -> bool {
    let Some(qualified) = node["qualifiedName"].as_str() else {
        return false;
    };
    if qualified == name {
        return true;
    }
    language == "kotlin"
        && qualified.rsplit_once("::").is_some_and(|(parent, _)| {
            node["filePath"]
                .as_str()
                .and_then(|path| files.get(path))
                .and_then(package)
                == Some(parent)
        })
}

/// Whether a Kotlin or Swift import names `name` itself, or aliases it. Such an
/// import takes priority over the package or module.
fn binds(import: &Value, name: &str) -> bool {
    // Kotlin import signatures can include the comments that follow.
    import["signature"]
        .as_str()
        .or_else(|| import["name"].as_str())
        .and_then(|text| text.lines().next())
        .and_then(|line| line.split("//").next())
        .and_then(|line| line.split("/*").next())
        .map(|line| line.trim().trim_end_matches(';').trim_end())
        .and_then(|line| line.rsplit(|c: char| c == '.' || c.is_whitespace()).next())
        .is_some_and(|last| last.trim_matches('`') == name)
}

/// Only Dart signatures contain parameters. Checking by line also covers the
/// second copy of each Dart site, which belongs to the file or class.
fn parameter(file: &Value, site: &Value, name: &str) -> bool {
    let Some(line) = site["line"].as_u64() else {
        return false;
    };
    nodes(file).any(|n| {
        matches!(n["kind"].as_str(), Some("function" | "method"))
            && n["startLine"].as_u64().is_some_and(|start| start <= line)
            && n["endLine"].as_u64().is_some_and(|end| end >= line)
            && n["signature"].as_str().is_some_and(|signature| {
                signature
                    .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                    .any(|word| word == name)
            })
    })
}

pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    if site["referenceKind"] != "calls" || site["parameterCall"] == true || !identifier(name) {
        return None;
    }
    let pool = names.get(name)?;
    if pool.len() > CEILING {
        return None;
    }
    let language = nodes(file).find(|n| n["kind"] == "file")?["language"].as_str()?;

    // The Dart kernel walks bodies twice and can emit a local function again as
    // if it were top-level, with the same ID. One unreachable copy hides both.
    // The reference database keeps the last copy, which affects confidence.
    let mut stored = BTreeMap::new();
    let mut hidden = BTreeSet::new();
    for node in pool {
        let id = node["id"].as_str()?;
        let open = reachable(files, path, site, node);
        stored.insert(id, open);
        if !open {
            hidden.insert(id);
        }
    }

    let mut target = None;
    for &node in pool {
        let other = node["filePath"].as_str()?;
        if hidden.contains(node["id"].as_str()?)
            || node["kind"] == "namespace"
            || (other != path && node["visibility"] == "private")
        {
            continue;
        }
        // A member, or a local function visible at this call.
        if !top_level(files, language, node, name) {
            return None;
        }
        let peer = other == path
            || match language {
                "kotlin" => files
                    .get(other)
                    .is_some_and(|f| package(f) == package(file)),
                "swift" => directory(other) == directory(path),
                _ => false,
            };
        if !peer {
            continue;
        }
        // Sites have no argument types, so overloads stay unresolved. A type or
        // variable with the same name can also be called.
        if node["kind"] != "function" || target.replace(node).is_some() {
            return None;
        }
    }
    let node = target?;
    let shadowed = if language == "dart" {
        parameter(file, site, name)
    } else {
        nodes(file).any(|n| n["kind"] == "import" && binds(n, name))
    };
    if shadowed {
        return None;
    }

    // Same confidence tiers as matchByExactName. Scope, not score, selects.
    let confidence = if stored.values().filter(|&&open| open).count() < 2 {
        0.9
    } else if ranking::proximity(path, node["filePath"].as_str()?) >= 30 {
        0.7
    } else {
        0.4
    };
    Some(Hit {
        node,
        strategy: "exact-match",
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PATHS: [&str; 3] = ["a.kt", "a.swift", "a.dart"];

    fn node(path: &str, kind: &str, qualified: &str, start: u64, end: u64) -> Value {
        let language = match path.rsplit('.').next() {
            Some("kt") => "kotlin",
            Some("swift") => "swift",
            _ => "dart",
        };
        json!({"id":format!("{path}:{qualified}:{start}"), "kind":kind, "language":language,
               "name":qualified.rsplit("::").next(), "qualifiedName":qualified,
               "filePath":path, "startLine":start, "endLine":end})
    }

    fn function(path: &str, qualified: &str, start: u64) -> Value {
        node(path, "function", qualified, start, start + 2)
    }

    fn import(path: &str, signature: &str) -> Value {
        let mut result = node(path, "import", "imported", 1, 1);
        result["signature"] = signature.into();
        result
    }

    fn project(all: Vec<Value>) -> Files {
        let mut files = Files::new();
        for n in all {
            let path = n["filePath"].as_str().unwrap().to_owned();
            files
                .entry(path.clone())
                .or_insert_with(|| json!({"nodes":[node(&path, "file", &path, 1, 99)]}))["nodes"]
                .as_array_mut()
                .unwrap()
                .push(n);
        }
        files
    }

    fn call(from: &Value, name: &str) -> Value {
        json!({"fromNodeId":from["id"], "referenceKind":"calls", "referenceName":name,
               "line":from["startLine"].as_u64().unwrap() + 1, "column":4})
    }

    /// Target ID and confidence of `site` in `path`.
    fn target(all: &[Value], site: &Value, path: &str) -> Option<(String, f64)> {
        let files = project(all.to_vec());
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" && n["language"] == files[path]["nodes"][0]["language"] {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        resolve(&files, &names, path, &files[path], site).map(|hit| {
            assert_eq!(hit.strategy, "exact-match");
            (hit.node["id"].as_str().unwrap().to_owned(), hit.confidence)
        })
    }

    fn found(id: &str, confidence: f64) -> Option<(String, f64)> {
        Some((id.to_owned(), confidence))
    }

    #[test]
    fn two_calls_from_run_resolve_in_every_language() {
        for path in PATHS {
            let run = function(path, "run", 5);
            let all = [function(path, "local", 1), run.clone()];
            let expected = found(&format!("{path}:local:1"), 0.9);
            let mut second = call(&run, "local");
            second["column"] = 13.into();
            assert_eq!(target(&all, &call(&run, "local"), path), expected);
            assert_eq!(target(&all, &second, path), expected);
            // Dart repeats both sites with the file as their source.
            second["fromNodeId"] = format!("{path}:{path}:1").into();
            assert_eq!(target(&all, &second, path), expected);

            second["parameterCall"] = true.into();
            assert_eq!(target(&all, &second, path), None);
            for name in ["missing", "x.local", "Make().local"] {
                assert_eq!(target(&all, &call(&run, name), path), None);
            }
            let mut value = call(&run, "local");
            value["referenceKind"] = "function_ref".into();
            assert_eq!(target(&all, &value, path), None);
        }
    }

    #[test]
    fn overloads_members_and_other_declarations_are_declined() {
        for path in PATHS {
            let run = function(path, "run", 9);
            let site = call(&run, "local");
            for extra in [
                function(path, "local", 4),
                node(path, "variable", "local", 4, 4),
                node(path, "class", "local", 4, 5),
                node(path, "method", "Box::local", 4, 5),
                // Abstract Dart members have kind function.
                function(path, "Box::local", 4),
                node(&format!("lib/{path}"), "method", "Box::local", 4, 5),
            ] {
                let all = [function(path, "local", 1), extra, run.clone()];
                assert_eq!(target(&all, &site, path), None);
            }
            let mut private = node(&format!("lib/{path}"), "method", "Box::local", 4, 5);
            private["visibility"] = "private".into();
            let all = [function(path, "local", 1), private, run.clone()];
            assert_eq!(
                target(&all, &site, path),
                found(&format!("{path}:local:1"), 0.4)
            );
        }
    }

    #[test]
    fn nested_functions_shadow_only_their_container() {
        for path in PATHS {
            let run = node(path, "function", "run", 10, 20);
            let other = function(path, "other", 30);
            let all = [
                function(path, "local", 1),
                run.clone(),
                function(path, "run::local", 12),
                other.clone(),
            ];
            assert_eq!(target(&all, &call(&run, "local"), path), None);
            assert_eq!(
                target(&all, &call(&other, "local"), path),
                found(&format!("{path}:local:1"), 0.9)
            );
        }
    }

    #[test]
    fn repeated_dart_local_function_is_not_top_level() {
        let path = "a.dart";
        let run = node(path, "function", "run", 10, 20);
        let other = function(path, "other", 30);
        let nested = function(path, "run::local", 12);
        let mut copy = function(path, "local", 12);
        copy["id"] = nested["id"].clone();
        let mut all = vec![run.clone(), nested, copy, other.clone()];
        assert_eq!(target(&all, &call(&run, "local"), path), None);
        assert_eq!(target(&all, &call(&other, "local"), path), None);
        all.push(function(path, "local", 1));
        assert_eq!(target(&all, &call(&run, "local"), path), None);
        // The stored copy looks top-level, so the reference sees two names.
        assert_eq!(
            target(&all, &call(&other, "local"), path),
            found("a.dart:local:1", 0.4)
        );
    }

    #[test]
    fn dart_parameters_shadow_and_other_libraries_stay_unresolved() {
        let path = "a.dart";
        let mut run = function(path, "run", 5);
        let site = call(&run, "local");
        run["signature"] = "void (int locality)".into();
        let all = [function(path, "local", 1), run.clone()];
        assert_eq!(target(&all, &site, path), found("a.dart:local:1", 0.9));
        let elsewhere = [function("b.dart", "local", 1), run.clone()];
        assert_eq!(target(&elsewhere, &site, path), None);
        run["signature"] = "void (int local())".into();
        let all = [function(path, "local", 1), run];
        assert_eq!(target(&all, &site, path), None);
    }

    #[test]
    fn kotlin_package_spans_directories_but_not_private_functions() {
        let path = "src/a.kt";
        let run = function(path, "app.core::run", 5);
        let site = call(&run, "local");
        let base = vec![node(path, "namespace", "app.core", 1, 1), run];
        let with = |other: &str, package: &str, visibility: &str| {
            let mut local = function(other, &format!("{package}::local"), 3);
            local["visibility"] = visibility.into();
            let mut all = base.clone();
            all.extend([node(other, "namespace", package, 1, 1), local]);
            all
        };
        let same = with("lib/b.kt", "app.core", "public");
        let expected = found("lib/b.kt:app.core::local:3", 0.9);
        assert_eq!(target(&same, &site, path), expected);
        let private = with("lib/b.kt", "app.core", "private");
        assert_eq!(target(&private, &site, path), None);
        let foreign = with("lib/b.kt", "app.other", "public");
        assert_eq!(target(&foreign, &site, path), None);

        let mut twice = same.clone();
        twice.push(function(path, "app.core::local", 9));
        assert_eq!(target(&twice, &site, path), None);
        let mut own = foreign;
        own.push(function(path, "app.core::local", 9));
        assert_eq!(
            target(&own, &site, path),
            found("src/a.kt:app.core::local:9", 0.4)
        );
    }

    #[test]
    fn swift_peers_share_a_directory() {
        let path = "Sources/App/a.swift";
        let run = function(path, "run", 5);
        let site = call(&run, "local");
        let peer = "Sources/App/b.swift";
        let mut local = function(peer, "local", 1);
        let all = [run.clone(), local.clone()];
        assert_eq!(
            target(&all, &site, path),
            found("Sources/App/b.swift:local:1", 0.9)
        );
        let own = function(path, "local", 9);
        let all = [run.clone(), local.clone(), own.clone()];
        assert_eq!(target(&all, &site, path), None);
        local["visibility"] = "private".into();
        let all = [run.clone(), local.clone()];
        assert_eq!(target(&all, &site, path), None);
        let all = [run.clone(), local, own];
        assert_eq!(
            target(&all, &site, path),
            found("Sources/App/a.swift:local:9", 0.7)
        );
        let all = [run, function("Sources/Other/b.swift", "local", 1)];
        assert_eq!(target(&all, &site, path), None);
    }

    #[test]
    fn explicit_import_shadows_the_package_or_module() {
        for (path, signature, shadows) in [
            ("a.kt", "import other.local", true),
            ("a.kt", "import other.helper as local // note", true),
            ("a.kt", "import other.`local`\n// next", true),
            ("a.kt", "import other.local.*", false),
            ("a.kt", "import other.local as helper", false),
            ("a.swift", "import func Other.local", true),
            ("a.swift", "import Foundation", false),
        ] {
            let run = function(path, "run", 5);
            let all = [
                import(path, signature),
                function(path, "local", 2),
                run.clone(),
            ];
            let result = target(&all, &call(&run, "local"), path);
            assert_eq!(result.is_none(), shadows, "{signature}");
        }
    }
}
