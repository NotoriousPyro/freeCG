// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Same-file lexical calls in component scripts, R and Lua.
use super::{identifier, nodes, unique, Hit, Names};
use crate::value::Value;

pub(super) fn resolve<'a>(
    names: &Names<'a>,
    path: &str,
    file: &Value,
    site: &Value,
) -> Option<Hit<'a>> {
    resolve_scoped(names, None, path, file, site)
}

pub(super) fn resolve_cf<'a>(
    names: &Names<'a>,
    other: &Names<'a>,
    path: &str,
    file: &Value,
    site: &Value,
) -> Option<Hit<'a>> {
    resolve_scoped(names, Some(other), path, file, site)
}

fn resolve_scoped<'a>(
    names: &Names<'a>,
    other: Option<&Names<'a>>,
    path: &str,
    file: &Value,
    site: &Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] != "calls" || site["parameterCall"] == true {
        return None;
    }
    let name = site["referenceName"].as_str().filter(|n| identifier(n))?;
    let source = nodes(file).find(|n| n["id"] == site["fromNodeId"])?;
    let pool = names.get(name).map_or(&[][..], Vec::as_slice);
    if pool.is_empty() && other.is_none() {
        return None;
    }
    if pool.len() > 500 {
        return None;
    }
    let mut scope = source["qualifiedName"].as_str()?;
    if matches!(source["kind"].as_str(), Some("file" | "component")) {
        scope = "";
    }
    loop {
        // Parameters shadow sibling and outer declarations. Decline
        // complicated signatures rather than guessing the callee.
        if !scope.is_empty()
            && nodes(file).any(|n| {
                n["qualifiedName"] == scope
                    && n["signature"].as_str().is_some_and(|s| {
                        s.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|part| part == name)
                    })
            })
        {
            return None;
        }
        let qualified = if scope.is_empty() {
            name.to_owned()
        } else {
            format!("{scope}::{name}")
        };
        let mut matches = pool
            .iter()
            .copied()
            .filter(|n| n["filePath"] == path && n["qualifiedName"] == qualified)
            .peekable();
        if matches.peek().is_some() {
            let node = unique(matches)?;
            if !matches!(node["kind"].as_str(), Some("function" | "method")) {
                return None;
            }
            if node["language"] == "lua" && node["startLine"].as_u64()? > site["line"].as_u64()? {
                return None;
            }
            return Some(Hit {
                node,
                strategy: "exact-match",
                confidence: if pool.len() == 1 {
                    0.9
                } else if super::ranking::proximity(path, path) >= 30 {
                    0.7
                } else {
                    0.4
                },
            });
        }
        if scope.is_empty() {
            // CFML can call a top-level script function from a tag or SQL
            // expression. Do not guess between files or expose nested methods.
            let foreign = other?;
            let node = unique(
                pool.iter()
                    .copied()
                    .chain(foreign.get(name).into_iter().flatten().copied()),
            )?;
            return (node["kind"] == "function" && node["qualifiedName"] == name).then_some(Hit {
                node,
                strategy: "exact-match",
                confidence: if pool.is_empty() { 0.5 } else { 0.9 },
            });
        }
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    #[test]
    fn cf_script_calls_respect_shadowing_and_ambiguity() {
        let target = json!({"filePath":"brush.cfs","qualifiedName":"paint","language":"cfscript","kind":"function"});
        let mut file = json!({"nodes":[{"id":"a","qualifiedName":"run","signature":"run(x)"}]});
        let site = json!({"fromNodeId":"a","referenceName":"paint","referenceKind":"calls"});
        let same = Names::default();
        let other = Names::from_iter([("paint", vec![&target])]);
        let resolve = |names: &Names<'_>, file: &Value| {
            resolve_cf(&same, names, "view.cfm", file, &site).map(|h| h.confidence)
        };
        assert_eq!(resolve(&other, &file), Some(0.5));
        let duplicate = json!({"filePath":"other.cfs","qualifiedName":"paint","kind":"function"});
        assert_eq!(
            resolve(
                &Names::from_iter([("paint", vec![&target, &duplicate])]),
                &file
            ),
            None
        );
        file["nodes"][0]["signature"] = json!("run(paint)");
        assert_eq!(resolve(&other, &file), None);
    }

    #[test]
    fn lua_requires_an_earlier_unshadowed_local() {
        let target = json!({"filePath":"a.lua","qualifiedName":"f","language":"lua","kind":"function","startLine":3});
        let mut file = json!({"nodes":[{"id":"a","qualifiedName":"run","signature":"run(x)"}]});
        let mut site =
            json!({"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":2});
        let names = Names::from_iter([("f", vec![&target])]);
        assert!(resolve(&names, "a.lua", &file, &site).is_none());
        site["line"] = json!(4);
        assert!(resolve(&names, "a.lua", &file, &site).is_some());
        assert!(resolve(&names, "b.lua", &file, &site).is_none());
        file["nodes"][0]["signature"] = json!("run(f)");
        assert!(resolve(&names, "a.lua", &file, &site).is_none());
    }
}
