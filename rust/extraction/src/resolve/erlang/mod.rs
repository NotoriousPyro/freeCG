// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Erlang includes, behaviours, application resources, and local, `mod::name`,
//! record and macro references, in the order of src/resolution/name-matcher.ts.
//! The fuzzy (case-insensitive) fallback and cross-language targets are not
//! ported.

use super::{nodes, ranking, reachable, Files, Hit, Names};
use serde_json::Value;

fn pool<'n, 'a>(names: &'n Names<'a>, name: &str) -> &'n [&'a Value] {
    names.get(name).map_or(&[][..], Vec::as_slice)
}

fn hit<'a>(node: &'a Value, strategy: &'static str, confidence: f64) -> Option<Hit<'a>> {
    Some(Hit {
        node,
        strategy,
        confidence,
    })
}

/// The first candidate in the call site's file, otherwise the first candidate.
fn call_site_first<'a>(path: &str, list: &[&'a Value]) -> Option<&'a Value> {
    list.iter()
        .find(|n| n["filePath"] == path)
        .or_else(|| list.first())
        .copied()
}

pub(super) fn app_resource(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.ends_with(".app") || path.ends_with(".app.src")
}

/// `a/b.hrl` or a bare `b.hrl`; other bare names are symbols.
fn path_like(name: &str) -> bool {
    name.contains('/')
        || name.rsplit_once('.').is_some_and(|(_, e)| {
            (1..=4).contains(&e.len())
                && e.starts_with(|c: char| c.is_ascii_alphabetic())
                && e.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// A remote module must match in full. A suffix can name an unrelated module.
fn qualified<'a>(
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
    name: &str,
) -> Option<Hit<'a>> {
    let named = pool(names, name.rsplit([':', '.']).next()?);
    let mut exact: Vec<_> = named
        .iter()
        .copied()
        .filter(|n| n["qualifiedName"] == name)
        .collect();
    // An include in a file without `-module` can only match an import
    // statement, which `names` omits.
    if site["referenceKind"] == "imports" {
        let matches = |n: &&Value| n["kind"] == "import" && n["qualifiedName"] == name;
        // An include elsewhere is not evidence that this header exists.
        exact.push(nodes(file).find(matches)?);
    }
    if let Some(node) = call_site_first(path, &exact) {
        if exact.len() == 1 || node["filePath"] == path {
            return Some(Hit::qualified(node));
        }
    }
    None
}

/// `names` holds Erlang declarations only, including file and namespace nodes.
pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let kind = site["referenceKind"].as_str()?;
    if !matches!(
        kind,
        "calls" | "references" | "imports" | "implements" | "instantiates"
    ) {
        return None;
    }
    // Behaviours and application resource entries can only name modules.
    if kind == "implements" || app_resource(path) {
        let modules: Vec<_> = pool(names, name)
            .iter()
            .copied()
            .filter(|n| n["kind"] == "namespace")
            .collect();
        return hit(call_site_first(path, &modules)?, "exact-match", 0.9);
    }
    if path_like(name) {
        if let Some(found) = super::file_path_hit(names, path, name) {
            return Some(found);
        }
    }
    if name.contains("::") || name.contains('.') {
        if let Some(found) = qualified(names, path, file, site, name) {
            return Some(found);
        }
    }
    let candidates: Vec<_> = pool(names, name)
        .iter()
        .copied()
        .filter(|n| n["kind"] != "import" && reachable(files, path, site, n))
        .collect();
    let (node, confidence) = ranking::choose(path, "erlang", site, &candidates)?;
    hit(node, "exact-match", confidence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{kind}:{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"erlang"})
    }

    fn file(path: &str, declarations: &[(&str, &str)]) -> (String, Value) {
        let mut list = vec![node(path, "file", path)];
        list[0]["name"] = path.rsplit('/').next().unwrap().into();
        list.extend(declarations.iter().map(|(k, q)| node(path, k, q)));
        (path.into(), json!({ "nodes": list }))
    }

    fn target(files: &Files, path: &str, kind: &str, name: &str) -> Option<(String, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        let site = json!({"referenceKind":kind, "referenceName":name, "line":1});
        resolve(files, &names, path, &files[path], &site)
            .map(|h| (h.node["id"].as_str().unwrap().to_owned(), h.confidence))
    }

    fn found(id: &str, confidence: f64) -> Option<(String, f64)> {
        Some((id.into(), confidence))
    }

    fn project() -> Files {
        Files::from([
            file(
                "src/a.erl",
                &[
                    ("namespace", "a"),
                    ("function", "a::run"),
                    ("struct", "a::state"),
                    ("constant", "a::LOG"),
                ],
            ),
            file("src/b.erl", &[("namespace", "b"), ("function", "b::run")]),
            file("include/h.hrl", &[("import", "other.hrl")]),
            file("include/other.hrl", &[]),
        ])
    }

    #[test]
    fn local_record_macro_and_qualified_references() {
        let files = project();
        let at = |kind, name| target(&files, "src/a.erl", kind, name);
        assert_eq!(
            at("calls", "b::run"),
            found("src/b.erl#function:b::run", 0.95)
        );
        assert_eq!(at("calls", "run"), found("src/a.erl#function:a::run", 0.4));
        assert_eq!(
            at("references", "state"),
            found("src/a.erl#struct:a::state", 0.9)
        );
        assert_eq!(at("calls", "LOG"), found("src/a.erl#constant:a::LOG", 0.9));
        assert_eq!(at("calls", "lists::map"), None);
    }

    #[test]
    fn partial_module_names_never_identify_a_remote_function() {
        let files = Files::from([
            file("src/a.erl", &[]),
            file("src/xb.erl", &[("function", "xb::run")]),
        ]);
        assert_eq!(target(&files, "src/a.erl", "calls", "b::run"), None);
    }

    #[test]
    fn includes_match_files_then_import_statements() {
        let mut files = project();
        let id = "include/other.hrl#file:include/other.hrl";
        let at = |files: &Files, name| target(files, "src/a.erl", "imports", name);
        assert_eq!(at(&files, "include/other.hrl"), found(id, 0.95));
        assert_eq!(at(&files, "app/include/other.hrl"), found(id, 0.7));
        assert_eq!(at(&files, "other.hrl"), found(id, 0.85));
        files.remove("include/other.hrl");
        assert_eq!(at(&files, "other.hrl"), None);
        assert_eq!(
            target(&files, "include/h.hrl", "imports", "other.hrl"),
            found("include/h.hrl#import:other.hrl", 0.95)
        );
        assert_eq!(at(&files, "missing.hrl"), None);
    }

    #[test]
    fn behaviours_and_app_resources_only_name_modules() {
        let mut files = project();
        files.extend([
            file("src/my.app.src", &[]),
            file("src/c.erl", &[("constant", "c::supervisor")]),
        ]);
        let module = "src/b.erl#namespace:b";
        assert_eq!(
            target(&files, "src/a.erl", "implements", "b"),
            found(module, 0.9)
        );
        for kind in ["imports", "references"] {
            assert_eq!(
                target(&files, "src/my.app.src", kind, "b"),
                found(module, 0.9)
            );
            assert_eq!(target(&files, "src/my.app.src", kind, "supervisor"), None);
        }
        assert_eq!(
            target(&files, "src/a.erl", "implements", "supervisor"),
            None
        );
    }
}
