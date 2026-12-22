// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! PHP and Ruby bare calls that bind to a declaration in the caller's file:
//! a top-level function, or a method of the caller's own class.
//!
//! Both kernels drop the receiver for self-calls (`$this->f()`, `self.f`,
//! `parent::f()`, `super.f`), so a bare name does not say which form was
//! written. Where the two readings could reach different targets, the site
//! stays unresolved. Cross-file calls and receiver calls are not followed.

use super::{identifier, nodes, ranking, Files, Hit, Names};
use serde_json::Value;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

/// PHP global functions that class methods are often named after.
const PHP_BUILTINS: &[&str] = &[
    "array_map",
    "count",
    "current",
    "date",
    "each",
    "end",
    "explode",
    "implode",
    "json_decode",
    "json_encode",
    "key",
    "next",
    "reset",
    "sort",
    "time",
    "trim",
];

fn parent(qualified: &str) -> Option<&str> {
    qualified.rsplit_once("::").map(|(parent, _)| parent)
}

fn is_container(node: &Value) -> bool {
    matches!(
        node["kind"].as_str(),
        Some("class" | "trait" | "module" | "enum" | "interface")
    )
}

/// Whether members of `scope` can come from somewhere else: a superclass,
/// mixin or trait. A trait's host class is unknown, so it always counts.
fn inherits(file: &Value, scope: &str) -> bool {
    nodes(file)
        .filter(|n| is_container(n) && n["qualifiedName"] == scope)
        .any(|owner| {
            owner["kind"] == "trait"
                || file["unresolvedReferences"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|r| {
                        r["fromNodeId"] == owner["id"]
                            && matches!(r["referenceKind"].as_str(), Some("extends" | "implements"))
                    })
        })
}

/// The only top-level function of this name in the file. `Err` means several.
fn function<'a>(file: &'a Value, language: &str, name: &str) -> Result<Option<&'a Value>, ()> {
    let namespaced = (language == "php")
        .then(|| {
            nodes(file)
                .find(|n| n["kind"] == "namespace")
                .and_then(|n| n["name"].as_str())
        })
        .flatten()
        .map(|space| format!("{space}::{name}"));
    let mut found = nodes(file).filter(|n| {
        n["kind"] == "function"
            && n["name"] == name
            && (n["qualifiedName"] == name
                || namespaced
                    .as_deref()
                    .is_some_and(|q| n["qualifiedName"] == q))
    });
    let first = found.next();
    if found.next().is_some() {
        return Err(());
    }
    Ok(first)
}

/// The declaration a bare `name()` written in `source` must mean.
fn local<'a>(file: &'a Value, language: &str, source: &Value, name: &str) -> Option<&'a Value> {
    if source["kind"] != "method" {
        // A def nested in a Ruby method still runs against that object.
        if language == "ruby" {
            let mut scope = source["qualifiedName"].as_str().and_then(parent);
            while let Some(outer) = scope {
                if nodes(file).any(|n| is_container(n) && n["qualifiedName"] == outer) {
                    return None;
                }
                scope = parent(outer);
            }
        }
        return function(file, language, name).ok()?;
    }
    let scope = parent(source["qualifiedName"].as_str()?)?;
    if !nodes(file).any(|n| is_container(n) && n["qualifiedName"] == scope) {
        return None;
    }
    let qualified = format!("{scope}::{name}");
    let mut methods =
        nodes(file).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified.as_str());
    if let Some(method) = methods.next() {
        if methods.next().is_some() {
            return None;
        }
        // PHP cannot tell `$this->f()` from a global `f()`, and `parent::f()`
        // inside `f` is not recursion in either language.
        if method["id"] == source["id"]
            || (language == "php"
                && (PHP_BUILTINS.contains(&name)
                    || !matches!(function(file, language, name), Ok(None))))
        {
            return None;
        }
        return Some(method);
    }
    // An inherited member would take precedence over a top-level function.
    if inherits(file, scope) {
        return None;
    }
    function(file, language, name).ok()?
}

pub(super) fn resolve<'a>(
    _files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] != "calls" {
        return None;
    }
    let name = site["referenceName"].as_str()?;
    let id = site["fromNodeId"].as_str()?;
    let source = nodes(file).find(|n| n["id"] == id)?;
    let language = nodes(file).find(|n| n["kind"] == "file")?["language"].as_str()?;
    let stem = match language {
        "php" => name,
        "ruby" => name.strip_suffix(['?', '!']).unwrap_or(name),
        _ => return None,
    };
    if !identifier(stem) || stem.contains('$') {
        return None;
    }
    // `use function Other\name;` points the bare name outside this file.
    if language == "php"
        && nodes(file).any(|n| {
            n["kind"] == "import"
                && n["name"]
                    .as_str()
                    .is_some_and(|i| i.rsplit('\\').next() == Some(name))
        })
    {
        return None;
    }
    let count = names.get(name)?.len();
    if count > CEILING {
        return None;
    }
    let node = local(file, language, source, name)?;
    let confidence = if count == 1 {
        0.9
    } else if ranking::proximity(path, path) >= 30 {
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

    fn node(kind: &str, qualified: &str, language: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{kind}:{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "language":language})
    }

    fn file(language: &str, declarations: &[(&str, &str)]) -> Value {
        let mut list = vec![node("file", "a", language)];
        list.extend(
            declarations
                .iter()
                .map(|(kind, qualified)| node(kind, qualified, language)),
        );
        json!({"nodes":list, "unresolvedReferences":[]})
    }

    fn target(file: &Value, from: &str, name: &str) -> Option<String> {
        let mut names = Names::new();
        for n in nodes(file).filter(|n| n["kind"] != "import") {
            names
                .entry(n["name"].as_str().unwrap())
                .or_default()
                .push(n);
        }
        let site = json!({"fromNodeId":from, "referenceKind":"calls", "referenceName":name});
        resolve(&Files::new(), &names, "a", file, &site)
            .map(|h| h.node["id"].as_str().unwrap().to_owned())
    }

    fn push(file: &mut Value, key: &str, value: Value) {
        file[key].as_array_mut().unwrap().push(value);
    }

    #[test]
    fn top_level_call_resolves_and_rejects_duplicates() {
        for language in ["php", "ruby"] {
            let mut source = file(language, &[("function", "twice"), ("function", "run")]);
            assert_eq!(
                target(&source, "function:run", "twice"),
                Some("function:twice".into())
            );
            assert_eq!(target(&source, "function:run", "missing"), None);
            push(&mut source, "nodes", node("function", "twice", language));
            assert_eq!(target(&source, "function:run", "twice"), None);
        }
    }

    #[test]
    fn own_class_method_and_php_self_call_ambiguity() {
        for language in ["php", "ruby"] {
            let mut source = file(
                language,
                &[
                    ("class", "C"),
                    ("method", "C::run"),
                    ("method", "C::twice"),
                    ("class", "D"),
                    ("method", "D::other"),
                ],
            );
            assert_eq!(
                target(&source, "method:C::run", "twice"),
                Some("method:C::twice".into())
            );
            assert_eq!(target(&source, "method:C::twice", "twice"), None);
            assert_eq!(target(&source, "method:D::other", "twice"), None);
            push(&mut source, "nodes", node("function", "twice", language));
            assert_eq!(
                target(&source, "method:C::run", "twice"),
                (language == "ruby").then(|| "method:C::twice".into())
            );
        }
    }

    #[test]
    fn inheritance_blocks_top_level_fallback() {
        for language in ["php", "ruby"] {
            let mut source = file(
                language,
                &[("function", "twice"), ("class", "C"), ("method", "C::run")],
            );
            assert!(target(&source, "method:C::run", "twice").is_some());
            push(
                &mut source,
                "unresolvedReferences",
                json!({"fromNodeId":"class:C","referenceKind":"extends","referenceName":"Base"}),
            );
            assert_eq!(target(&source, "method:C::run", "twice"), None);
        }
    }

    #[test]
    fn php_namespace_and_function_import() {
        let mut source = file(
            "php",
            &[
                ("namespace", "App"),
                ("function", "App::twice"),
                ("function", "App::run"),
            ],
        );
        assert_eq!(
            target(&source, "function:App::run", "twice"),
            Some("function:App::twice".into())
        );
        push(
            &mut source,
            "nodes",
            json!({"kind":"import","name":"Other\\twice"}),
        );
        assert_eq!(target(&source, "function:App::run", "twice"), None);
    }

    #[test]
    fn ruby_predicates_resolve_and_nested_defs_stay_private() {
        let source = file(
            "ruby",
            &[
                ("function", "ready?"),
                ("function", "run"),
                ("function", "outer::hidden"),
            ],
        );
        assert_eq!(
            target(&source, "function:run", "ready?"),
            Some("function:ready?".into())
        );
        assert_eq!(target(&source, "function:run", "hidden"), None);
    }
}
