// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! C# method calls: `Helper()` on an enclosing type and `Type.Method()` static calls.
//!
//! Sites carry no argument types, so an overloaded target stays unresolved
//! (the reference matcher in src/resolution/name-matcher.ts picks one). Partial
//! types are covered by looking methods up by qualified name in every file.
//! Variable and `this` receivers, inherited members, constructors, generic
//! calls, qualified receivers and `using static` are not followed.

use super::{identifier, nodes, ranking, unique, Files, Hit, Names};
use serde_json::Value;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

fn is_type(node: &Value) -> bool {
    matches!(
        node["kind"].as_str(),
        Some("class" | "struct" | "interface" | "enum")
    )
}

fn parent(qualified: &str) -> Option<&str> {
    qualified.rsplit_once("::").map(|(parent, _)| parent)
}

fn pool<'n, 'a>(names: &'n Names<'a>, name: &str) -> Option<&'n [&'a Value]> {
    let pool = names.get(name).map_or(&[][..], Vec::as_slice);
    (pool.len() <= CEILING).then_some(pool)
}

/// Every declaration named `name` directly inside `owner`.
fn members<'n, 'a: 'n>(
    pool: &'n [&'a Value],
    owner: &str,
    name: &str,
) -> impl Iterator<Item = &'a Value> + 'n {
    let qualified = format!("{owner}::{name}");
    pool.iter()
        .copied()
        .filter(move |n| n["qualifiedName"] == qualified.as_str())
}

/// Whether any part of the type has a base list. `None` means it cannot be told.
fn inherits(files: &Files, names: &Names<'_>, owner: &Value) -> Option<bool> {
    let qualified = owner["qualifiedName"].as_str()?;
    for part in pool(names, owner["name"].as_str()?)?
        .iter()
        .filter(|n| is_type(n) && n["qualifiedName"] == qualified)
    {
        let file = files.get(part["filePath"].as_str()?)?;
        if file["unresolvedReferences"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|r| r["fromNodeId"] == part["id"] && r["referenceKind"] == "extends")
        {
            return Some(true);
        }
    }
    Some(false)
}

/// `Helper()`: the innermost enclosing type that declares the name.
fn local_call<'a>(
    files: &Files,
    names: &Names<'a>,
    file: &'a Value,
    source: &'a Value,
    name: &str,
) -> Option<&'a Value> {
    let pool = pool(names, name)?;
    let mut scope = source["qualifiedName"].as_str()?;
    if !is_type(source) {
        scope = parent(scope)?;
    }
    loop {
        // Leaving the types (namespace or file) ends the search.
        let owner = nodes(file).find(|n| is_type(n) && n["qualifiedName"] == scope)?;
        let mut declared = members(pool, scope, name).peekable();
        if declared.peek().is_some() {
            // A delegate field, property or nested type also takes the name.
            return unique(declared).filter(|n| n["kind"] == "method");
        }
        // An inherited member would hide one declared further out.
        if inherits(files, names, owner)? {
            return None;
        }
        scope = parent(scope)?;
    }
}

/// Whether `namespace` or type `owner` is open at `source` in `file`.
fn visible(file: &Value, source: &str, owner: &str) -> bool {
    source
        .strip_prefix(owner)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::") || rest.starts_with('.'))
        || nodes(file).any(|n| {
            n["kind"] == "import"
                && n["name"] == owner
                && n["signature"].as_str().is_some_and(|s| {
                    !s.contains('=') && !s.split_whitespace().any(|w| w == "static")
                })
        })
}

/// The single type a simple receiver name denotes. Any second type with that
/// name anywhere declines, unless it is another part of the same one.
fn type_named<'a>(names: &Names<'a>, file: &'a Value, source: &str, name: &str) -> Option<&'a str> {
    let pool = pool(names, name)?;
    // A value with the receiver's name, or a `using X = ...` alias, hides it.
    let mut scope = Some(source);
    while let Some(owner) = scope {
        if members(pool, owner, name)
            .any(|n| matches!(n["kind"].as_str(), Some("field" | "constant" | "property")))
        {
            return None;
        }
        scope = parent(owner);
    }
    if nodes(file).any(|n| {
        n["kind"] == "import"
            && n["signature"]
                .as_str()
                .and_then(|s| s.split_once('='))
                .is_some_and(|(alias, _)| alias.split_whitespace().last() == Some(name))
    }) {
        return None;
    }
    let mut types = pool.iter().copied().filter(|n| is_type(n));
    let first = types.next()?["qualifiedName"].as_str()?;
    if types.any(|n| n["qualifiedName"] != first) {
        return None;
    }
    parent(first)
        .is_none_or(|owner| visible(file, source, owner))
        .then_some(first)
}

pub(super) fn resolve<'a>(
    files: &'a Files,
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

    if identifier(name) {
        let node = local_call(files, names, file, source, name)?;
        // Reference confidence for an exact-name match.
        let confidence = if names.get(name)?.len() == 1 {
            0.9
        } else if ranking::proximity(path, node["filePath"].as_str()?) >= 30 {
            0.7
        } else {
            0.4
        };
        return Some(Hit {
            node,
            strategy: "exact-match",
            confidence,
        });
    }

    let (receiver, member) = name.split_once('.')?;
    // Lowercase receivers are variables by convention.
    if !identifier(receiver) || !identifier(member) || !receiver.starts_with(char::is_uppercase) {
        return None;
    }
    let owner = type_named(names, file, source["qualifiedName"].as_str()?, receiver)?;
    let node = unique(members(pool(names, member)?, owner, member))?;
    (node["kind"] == "method" && node["isStatic"] == true).then_some(Hit {
        node,
        strategy: "qualified-name",
        confidence: 0.85,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"csharp",
               "isStatic":true})
    }

    fn file(path: &str, declarations: &[(&str, &str)]) -> (String, Value) {
        let nodes: Vec<_> = declarations
            .iter()
            .map(|(kind, qualified)| node(path, kind, qualified))
            .collect();
        (
            path.into(),
            json!({"nodes":nodes, "unresolvedReferences":[]}),
        )
    }

    fn runner() -> (String, Value) {
        file(
            "Runner.cs",
            &[
                ("class", "Runner"),
                ("method", "Runner::Run"),
                ("method", "Runner::Helper"),
            ],
        )
    }

    fn math_box() -> (String, Value) {
        file(
            "MathBox.cs",
            &[("class", "MathBox"), ("method", "MathBox::Twice")],
        )
    }

    fn target(files: &Files, name: &str) -> Option<(String, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        let site = json!({"fromNodeId":"Runner.cs#Runner::Run",
                          "referenceKind":"calls", "referenceName":name});
        resolve(files, &names, "Runner.cs", &files["Runner.cs"], &site)
            .map(|h| (h.node["id"].as_str().unwrap().to_owned(), h.confidence))
    }

    fn push(files: &mut Files, path: &str, key: &str, value: Value) {
        files.get_mut(path).unwrap()[key]
            .as_array_mut()
            .unwrap()
            .push(value);
    }

    #[test]
    fn local_method_and_cross_file_static_call() {
        let files = Files::from([runner(), math_box()]);
        assert_eq!(
            target(&files, "Helper"),
            Some(("Runner.cs#Runner::Helper".into(), 0.9))
        );
        assert_eq!(
            target(&files, "MathBox.Twice"),
            Some(("MathBox.cs#MathBox::Twice".into(), 0.85))
        );
        assert_eq!(target(&files, "Twice"), None);
        assert_eq!(target(&files, "box.Twice"), None);
    }

    #[test]
    fn overloads_instance_methods_and_duplicate_types_are_declined() {
        let mut files = Files::from([runner(), math_box()]);
        // A partial class can hold the overload in another file.
        files.extend([file(
            "Part.cs",
            &[
                ("class", "Runner"),
                ("method", "Runner::Helper"),
                ("class", "MathBox"),
                ("method", "MathBox::Twice"),
            ],
        )]);
        assert_eq!(target(&files, "Helper"), None);
        assert_eq!(target(&files, "MathBox.Twice"), None);

        let mut files = Files::from([runner(), math_box()]);
        files.get_mut("MathBox.cs").unwrap()["nodes"][1]["isStatic"] = false.into();
        assert_eq!(target(&files, "MathBox.Twice"), None);

        let mut files = Files::from([runner(), math_box()]);
        files.extend([file("Other.cs", &[("class", "N::MathBox")])]);
        assert_eq!(target(&files, "MathBox.Twice"), None);
    }

    #[test]
    fn namespaces_need_scope_or_using_and_members_hide_types() {
        let other = file(
            "MathBox.cs",
            &[("class", "N::MathBox"), ("method", "N::MathBox::Twice")],
        );
        let mut files = Files::from([runner(), other]);
        assert_eq!(target(&files, "MathBox.Twice"), None);
        push(
            &mut files,
            "Runner.cs",
            "nodes",
            json!({"kind":"import","name":"N","signature":"using N;"}),
        );
        assert!(target(&files, "MathBox.Twice").is_some());
        push(
            &mut files,
            "Runner.cs",
            "nodes",
            node("Runner.cs", "property", "Runner::MathBox"),
        );
        assert_eq!(target(&files, "MathBox.Twice"), None);
    }

    #[test]
    fn base_lists_block_outer_lookup_but_not_own_methods() {
        let mut files = Files::from([runner()]);
        push(
            &mut files,
            "Runner.cs",
            "unresolvedReferences",
            json!({"fromNodeId":"Runner.cs#Runner","referenceKind":"extends",
                   "referenceName":"Base"}),
        );
        assert!(target(&files, "Helper").is_some());

        // Move the caller into a nested type, with `Helper` declared outside it.
        let (_, mut nested) = file(
            "Runner.cs",
            &[
                ("class", "Outer"),
                ("method", "Outer::Helper"),
                ("class", "Outer::Inner"),
                ("method", "Outer::Inner::Run"),
            ],
        );
        nested["nodes"][3]["id"] = "Runner.cs#Runner::Run".into();
        let mut files = Files::from([("Runner.cs".into(), nested)]);
        assert!(target(&files, "Helper").is_some());
        push(
            &mut files,
            "Runner.cs",
            "unresolvedReferences",
            json!({"fromNodeId":"Runner.cs#Outer::Inner","referenceKind":"extends",
                   "referenceName":"Base"}),
        );
        assert_eq!(target(&files, "Helper"), None);
    }
}
