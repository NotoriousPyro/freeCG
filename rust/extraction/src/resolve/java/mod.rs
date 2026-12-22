// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Java method calls and constructors: the enclosing class's own methods,
//! `new X()` and `X.method()` static calls.
//!
//! Sites carry no argument types, so an overloaded target stays unresolved
//! (the reference matcher in src/resolution/name-matcher.ts picks one). Types
//! come from the caller's file, a single-type import, or the same package in
//! the same directory. Inherited members, variable receivers, static imports
//! and wildcard imports are not followed.

use super::{identifier, nodes, unique, Files, Hit, Names};
use serde_json::Value;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

fn is_type(node: &Value) -> bool {
    matches!(node["kind"].as_str(), Some("class" | "enum" | "interface"))
}

fn parent(qualified: &str) -> Option<&str> {
    qualified.rsplit_once("::").map(|(parent, _)| parent)
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// The only method with this qualified name. `Err` means overloaded.
fn method<'a>(file: &'a Value, owner: &str, name: &str) -> Result<Option<&'a Value>, ()> {
    let qualified = format!("{owner}::{name}");
    let mut found =
        nodes(file).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified.as_str());
    let first = found.next();
    if found.next().is_some() {
        return Err(());
    }
    Ok(first)
}

/// The type a simple name denotes at `source`, and whether an import named it.
fn type_named<'a>(
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    source: &str,
    name: &str,
) -> Option<(&'a Value, bool)> {
    let package = nodes(file)
        .find(|n| n["kind"] == "namespace")
        .and_then(|n| n["name"].as_str());
    let qualified = package.map_or_else(|| name.to_owned(), |p| format!("{p}::{name}"));

    let mut local = nodes(file).filter(|n| is_type(n) && n["name"] == name);
    if let Some(found) = local.next() {
        if local.next().is_some() {
            return None;
        }
        // A nested type is visible only inside the type that declares it.
        let visible = found["qualifiedName"] == qualified.as_str()
            || parent(found["qualifiedName"].as_str()?).is_some_and(|owner| {
                source
                    .strip_prefix(owner)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
            });
        return visible.then_some((found, false));
    }

    let pool = names.get(name).map_or(&[][..], Vec::as_slice);
    if pool.len() > CEILING {
        return None;
    }
    let types = pool.iter().copied().filter(|n| is_type(n));

    let mut imports = nodes(file).filter(|n| {
        n["kind"] == "import"
            && n["name"]
                .as_str()
                .is_some_and(|i| i.rsplit('.').next() == Some(name))
            && n["signature"]
                .as_str()
                .is_some_and(|s| !s.contains('*') && !s.starts_with("import static "))
    });
    if let Some(import) = imports.next() {
        if imports.next().is_some() {
            return None;
        }
        // An import of a type outside the repository must not fall back.
        let (from, symbol) = import["name"].as_str()?.rsplit_once('.')?;
        let target = format!("{from}::{symbol}");
        return unique(types.filter(|n| n["qualifiedName"] == target.as_str())).map(|n| (n, true));
    }

    unique(types.filter(|n| {
        n["qualifiedName"] == qualified.as_str()
            && n["filePath"]
                .as_str()
                .is_some_and(|other| directory(other) == directory(path))
    }))
    .map(|n| (n, false))
}

/// `helper()`: the innermost enclosing type that declares exactly one.
fn local_call<'a>(file: &'a Value, site: &Value, name: &str) -> Option<&'a Value> {
    let id = site["fromNodeId"].as_str()?;
    let source = nodes(file).find(|n| n["id"] == id)?;
    let mut scope = source["qualifiedName"].as_str()?;
    if !is_type(source) {
        scope = parent(scope)?;
    }
    loop {
        let owner = unique(nodes(file).filter(|n| is_type(n) && n["qualifiedName"] == scope))?;
        let inherits = file["unresolvedReferences"].as_array()?.iter().any(|r| {
            r["fromNodeId"] == owner["id"]
                && matches!(r["referenceKind"].as_str(), Some("extends" | "implements"))
        });
        if let Some(found) = method(file, scope, name).ok()? {
            // The kernel writes `super.f()` as `f()`, which is not recursion.
            let object_method = matches!(
                name,
                "toString" | "equals" | "hashCode" | "clone" | "finalize"
            );
            return (found["id"] != id || !(inherits || object_method)).then_some(found);
        }
        // An inherited member would hide one declared further out.
        if inherits {
            return None;
        }
        scope = parent(scope)?;
    }
}

/// Reference confidence for an exact-name match within the caller's directory.
fn exact<'a>(names: &Names<'a>, path: &str, node: &'a Value, name: &str) -> Option<Hit<'a>> {
    let count = names.get(name)?.len();
    if count > CEILING {
        return None;
    }
    let confidence = if count == 1 {
        0.9
    } else if directory(path).contains('/') {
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

pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let id = site["fromNodeId"].as_str()?;
    let source = || {
        nodes(file)
            .find(|n| n["id"] == id)
            .and_then(|n| n["qualifiedName"].as_str())
    };
    match site["referenceKind"].as_str()? {
        "instantiates" if identifier(name) => {
            let (node, imported) = type_named(names, path, file, source()?, name)?;
            if node["kind"] == "enum" {
                None
            } else if imported {
                Some(Hit::imported(node))
            } else {
                exact(names, path, node, name)
            }
        }
        "calls" if identifier(name) => exact(names, path, local_call(file, site, name)?, name),
        "calls" => {
            let (receiver, member) = name.split_once('.')?;
            // Lowercase receivers are variables by convention, and a field
            // hides a type of the same name.
            if !identifier(receiver)
                || !identifier(member)
                || !receiver.starts_with(char::is_uppercase)
                || nodes(file).any(|n| {
                    n["name"] == receiver
                        && matches!(n["kind"].as_str(), Some("field" | "constant" | "variable"))
                })
            {
                return None;
            }
            let (owner, imported) = type_named(names, path, file, source()?, receiver)?;
            let target = files.get(owner["filePath"].as_str()?)?;
            let node = method(target, owner["qualifiedName"].as_str()?, member).ok()??;
            if node["isStatic"] != true {
                return None;
            }
            Some(if imported {
                Hit::imported(node)
            } else {
                Hit {
                    node,
                    strategy: "qualified-name",
                    confidence: 0.85,
                }
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"java",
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
            "Runner.java",
            &[
                ("class", "Runner"),
                ("method", "Runner::run"),
                ("method", "Runner::helper"),
            ],
        )
    }

    fn math_box() -> (String, Value) {
        file(
            "MathBox.java",
            &[
                ("class", "MathBox"),
                ("method", "MathBox::MathBox"),
                ("method", "MathBox::twice"),
            ],
        )
    }

    fn target(files: &Files, kind: &str, name: &str) -> Option<(String, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        let site = json!({"fromNodeId":"Runner.java#Runner::run",
                          "referenceKind":kind, "referenceName":name});
        resolve(files, &names, "Runner.java", &files["Runner.java"], &site)
            .map(|h| (h.node["id"].as_str().unwrap().to_owned(), h.confidence))
    }

    fn push(files: &mut Files, path: &str, key: &str, value: Value) {
        files.get_mut(path).unwrap()[key]
            .as_array_mut()
            .unwrap()
            .push(value);
    }

    #[test]
    fn local_method_constructor_and_cross_file_static_call() {
        let files = Files::from([runner(), math_box()]);
        assert_eq!(
            target(&files, "calls", "helper"),
            Some(("Runner.java#Runner::helper".into(), 0.9))
        );
        assert_eq!(
            target(&files, "instantiates", "MathBox"),
            Some(("MathBox.java#MathBox".into(), 0.4))
        );
        assert_eq!(
            target(&files, "calls", "MathBox.twice"),
            Some(("MathBox.java#MathBox::twice".into(), 0.85))
        );
        assert_eq!(target(&files, "calls", "twice"), None);
        assert_eq!(target(&files, "calls", "box.twice"), None);
    }

    #[test]
    fn overloads_and_instance_methods_are_declined() {
        let mut files = Files::from([runner(), math_box()]);
        for (path, qualified) in [
            ("Runner.java", "Runner::helper"),
            ("MathBox.java", "MathBox::twice"),
        ] {
            push(&mut files, path, "nodes", node(path, "method", qualified));
        }
        assert_eq!(target(&files, "calls", "helper"), None);
        assert_eq!(target(&files, "calls", "MathBox.twice"), None);
        files.extend([math_box()]);
        files.get_mut("MathBox.java").unwrap()["nodes"][2]["isStatic"] = false.into();
        assert_eq!(target(&files, "calls", "MathBox.twice"), None);
    }

    #[test]
    fn package_directory_and_imports_bound_the_type() {
        let other = file(
            "lib/MathBox.java",
            &[("class", "p::MathBox"), ("method", "p::MathBox::twice")],
        );
        let mut files = Files::from([runner(), other]);
        assert_eq!(target(&files, "calls", "MathBox.twice"), None);
        push(
            &mut files,
            "Runner.java",
            "nodes",
            json!({"kind":"import","name":"p.MathBox","signature":"import p.MathBox;"}),
        );
        assert_eq!(
            target(&files, "calls", "MathBox.twice"),
            Some(("lib/MathBox.java#p::MathBox::twice".into(), 0.9))
        );
        // The import names a different package, so the neighbor is hidden.
        files.remove("lib/MathBox.java");
        files.extend([math_box()]);
        assert_eq!(target(&files, "calls", "MathBox.twice"), None);
    }

    #[test]
    fn inherited_members_block_outer_and_super_calls() {
        let mut files = Files::from([runner()]);
        push(
            &mut files,
            "Runner.java",
            "unresolvedReferences",
            json!({"fromNodeId":"Runner.java#Runner","referenceKind":"extends",
                   "referenceName":"Base"}),
        );
        assert_eq!(target(&files, "calls", "run"), None);
        assert!(target(&files, "calls", "helper").is_some());
        assert_eq!(target(&files, "calls", "missing"), None);
    }
}
