// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C and C++ bare calls to free functions in the caller's file, or in a file
//! it directly includes with quotes.
//!
//! The kernel records neither `static` nor prototypes. A definition in another
//! translation unit could therefore be private, and is never selected. An
//! included definition is visible whatever its linkage.
//!
//! Parameters and locals have no nodes. A site marked `parameterCall` is
//! rejected, but unmarked shadows cannot be detected here.

use super::{identifier, nodes, ranking, reachable, unique, Files, Hit, Names};
use serde_json::Value;
use std::collections::BTreeSet;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

/// Repository path of a quoted include, relative to the including file.
fn included(path: &str, import: &Value) -> Option<String> {
    // The import name alone does not distinguish quotes from angle brackets.
    if !import["signature"].as_str()?.contains('"') {
        return None;
    }
    let mut parts: Vec<_> = path.split('/').collect();
    parts.pop();
    for part in import["name"].as_str()?.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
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
    // `this->f()` and `a.b.f()` are emitted as a bare `f`, and an implicit
    // member call looks the same. A known method makes the site uncertain.
    if pool.len() > CEILING || pool.iter().any(|n| n["kind"] == "method") {
        return None;
    }
    let includes: BTreeSet<_> = if pool.iter().any(|n| n["filePath"] != path) {
        nodes(file)
            .filter(|n| n["kind"] == "import")
            .filter_map(|n| included(path, n))
            .collect()
    } else {
        BTreeSet::new()
    };
    let visible: Vec<_> = pool
        .iter()
        .copied()
        .filter(|n| {
            n["filePath"]
                .as_str()
                .is_some_and(|other| other == path || includes.contains(other))
                && reachable(files, path, site, n)
        })
        .collect();
    if visible.is_empty() {
        return None;
    }

    let source = nodes(file).find(|n| n["id"] == site["fromNodeId"])?;
    // Struct and enum tags have their own namespace in C.
    let tags = source["language"] == "c";
    let mut scope = if source["kind"] == "file" {
        ""
    } else {
        source["qualifiedName"].as_str()?
    };
    // The innermost declaration hides those in enclosing namespaces.
    let node = loop {
        let qualified = if scope.is_empty() {
            name.to_owned()
        } else {
            format!("{scope}::{name}")
        };
        let mut declared = visible
            .iter()
            .copied()
            .filter(|n| {
                n["qualifiedName"] == qualified.as_str()
                    && !(tags && matches!(n["kind"].as_str(), Some("struct" | "enum")))
            })
            .peekable();
        if declared.peek().is_some() {
            // Sites have no argument types, so overloads stay unresolved.
            let node = unique(declared.filter(|n| n["kind"] == "function"))?;
            // Indirect includes are not followed. Another definition anywhere
            // could be the one that a cross-file call really sees.
            if node["filePath"] != path {
                unique(pool.iter().filter(|n| {
                    n["kind"] == "function" && n["qualifiedName"] == qualified.as_str()
                }))?;
            }
            break node;
        }
        if scope.is_empty() {
            return None;
        }
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    };

    // Same confidence tiers as matchByExactName. Scope, not score, selects.
    let ambiguous = pool
        .iter()
        .filter(|n| reachable(files, path, site, n))
        .nth(1)
        .is_some();
    let confidence = if !ambiguous {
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

    fn node(path: &str, kind: &str, qualified: &str, start: u64, end: u64) -> Value {
        let language = if path.ends_with(".c") || path.ends_with(".h") {
            "c"
        } else {
            "cpp"
        };
        json!({"id":format!("{path}:{qualified}:{start}"), "kind":kind, "language":language,
               "name":qualified.rsplit("::").next(), "qualifiedName":qualified,
               "filePath":path, "startLine":start, "endLine":end})
    }

    fn function(path: &str, qualified: &str, start: u64) -> Value {
        node(path, "function", qualified, start, start + 2)
    }

    fn include(path: &str, text: &str) -> Value {
        let mut result = node(path, "import", text.trim_matches(['"', '<', '>']), 1, 1);
        result["name"] = text.trim_matches(['"', '<', '>']).into();
        result["signature"] = format!("#include {text}").into();
        result
    }

    fn project(all: Vec<Value>) -> Files {
        let mut files = Files::new();
        for node in all {
            let path = node["filePath"].as_str().unwrap().to_owned();
            files.entry(path).or_insert_with(|| json!({"nodes":[]}))["nodes"]
                .as_array_mut()
                .unwrap()
                .push(node);
        }
        files
    }

    fn call(from: &Value, name: &str) -> Value {
        json!({"fromNodeId":from["id"], "referenceKind":"calls", "referenceName":name,
               "line":from["startLine"].as_u64().unwrap() + 1, "column":4})
    }

    /// Target id and confidence of a call to `name` inside `from`.
    fn target(files: &Files, site: &Value, path: &str) -> Option<(String, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        resolve(files, &names, path, &files[path], site).map(|hit| {
            assert_eq!(hit.strategy, "exact-match");
            (hit.node["id"].as_str().unwrap().to_owned(), hit.confidence)
        })
    }

    fn found(id: &str, confidence: f64) -> Option<(String, f64)> {
        Some((id.to_owned(), confidence))
    }

    #[test]
    fn local_helper_in_c_and_cpp() {
        for path in ["calc.c", "calc.cpp"] {
            let run = function(path, "run", 5);
            let files = project(vec![function(path, "helper", 1), run.clone()]);
            let expected = format!("{path}:helper:1");
            let mut site = call(&run, "helper");
            assert_eq!(target(&files, &site, path), found(&expected, 0.9));
            site["parameterCall"] = true.into();
            assert_eq!(target(&files, &site, path), None);
            for name in ["missing", "x.helper", "make().helper", "ns::helper"] {
                assert_eq!(target(&files, &call(&run, name), path), None);
            }
            let mut value = call(&run, "helper");
            value["referenceKind"] = "function_ref".into();
            assert_eq!(target(&files, &value, path), None);
        }
    }

    #[test]
    fn other_translation_units_neither_leak_nor_hide_local_functions() {
        let run = function("a.c", "run", 5);
        let mut all = vec![run.clone(), function("b.c", "helper", 1)];
        let site = call(&run, "helper");
        assert_eq!(target(&project(all.clone()), &site, "a.c"), None);
        all.push(function("a.c", "helper", 1));
        assert_eq!(
            target(&project(all), &site, "a.c"),
            found("a.c:helper:1", 0.4)
        );
    }

    #[test]
    fn quoted_include_exposes_a_unique_definition() {
        let path = "src/a.c";
        let run = function(path, "run", 5);
        let site = call(&run, "helper");
        let resolved = |text: &str, extra: Vec<Value>| {
            let mut all = vec![
                include(path, text),
                run.clone(),
                function("inc/util.h", "helper", 1),
            ];
            all.extend(extra);
            target(&project(all), &site, path)
        };
        let expected = found("inc/util.h:helper:1", 0.9);
        assert_eq!(resolved("\"../inc/util.h\"", vec![]), expected);
        assert_eq!(resolved("<../inc/util.h>", vec![]), None);
        assert_eq!(resolved("\"util.h\"", vec![]), None);
        assert_eq!(resolved("\"../../inc/util.h\"", vec![]), None);
        let other = function("lib/b.c", "helper", 1);
        assert_eq!(resolved("\"../inc/util.h\"", vec![other]), None);
        // A visible local definition competes with the included one.
        let local = function(path, "helper", 1);
        assert_eq!(resolved("\"../inc/util.h\"", vec![local]), None);
    }

    #[test]
    fn overloads_and_methods_are_declined() {
        let path = "calc.cpp";
        let run = function(path, "run", 9);
        let site = call(&run, "helper");
        for extra in [
            function(path, "helper", 4),
            node("box.cpp", "method", "Box::helper", 1, 3),
        ] {
            let files = project(vec![function(path, "helper", 1), extra, run.clone()]);
            assert_eq!(target(&files, &site, path), None);
        }
    }

    #[test]
    fn innermost_cpp_namespace_wins() {
        let path = "calc.cpp";
        let run = function(path, "a::b::run", 20);
        let outer = function(path, "helper", 1);
        let middle = function(path, "a::helper", 5);
        let sibling = function(path, "c::helper", 9);
        let site = call(&run, "helper");
        let files = project(vec![outer.clone(), sibling.clone(), run.clone()]);
        assert_eq!(target(&files, &site, path), found("calc.cpp:helper:1", 0.4));
        let files = project(vec![outer.clone(), middle, sibling.clone(), run.clone()]);
        assert_eq!(
            target(&files, &site, path),
            found("calc.cpp:a::helper:5", 0.4)
        );
        assert_eq!(
            target(&project(vec![sibling, run.clone()]), &site, path),
            None
        );
        // A non-function in a nearer scope hides the outer function.
        for kind in ["variable", "class"] {
            let hidden = node(path, kind, "a::helper", 5, 5);
            let files = project(vec![outer.clone(), hidden, run.clone()]);
            assert_eq!(target(&files, &site, path), None);
        }
    }

    #[test]
    fn nested_functions_and_c_tags_follow_scope() {
        let path = "calc.c";
        let run = node(path, "function", "run", 10, 20);
        let other = function(path, "other", 30);
        let nested = function(path, "run::helper", 11);
        let tag = node(path, "struct", "helper", 1, 3);
        let files = project(vec![nested, run.clone(), other.clone()]);
        assert_eq!(
            target(&files, &call(&run, "helper"), path),
            found("calc.c:run::helper:11", 0.9)
        );
        assert_eq!(target(&files, &call(&other, "helper"), path), None);
        let files = project(vec![tag, function(path, "helper", 5), run.clone()]);
        assert_eq!(
            target(&files, &call(&run, "helper"), path),
            found("calc.c:helper:5", 0.4)
        );
    }

    #[test]
    fn file_scope_calls_start_at_the_global_scope() {
        let path = "calc.cpp";
        let mut root = node(path, "file", "calc.cpp", 1, 30);
        root["id"] = "file:calc.cpp".into();
        let site = call(&root, "helper");
        let files = project(vec![root.clone(), function(path, "helper", 5)]);
        assert_eq!(target(&files, &site, path), found("calc.cpp:helper:5", 0.9));
        let files = project(vec![root, function(path, "ns::helper", 5)]);
        assert_eq!(target(&files, &site, path), None);
    }
}
