// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::{methods, nodes, Hit, Names};
use crate::value::Value;
use regex::Regex;
use std::{collections::BTreeMap, sync::LazyLock};

static DECL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b([A-Za-z_]\w*)\s*(?:=\s*new\s+([A-Za-z_$][\w.$]*)|:\s*([A-Z][\w.$]*))").unwrap()
});

/// Cache only inferred type names on local call sites, never source lines.
/// Scan declarations once per file, even for a frequently used receiver.
pub fn annotate_receivers(file: &mut Value, source: &str) {
    let scopes: Vec<_> = nodes(file)
        .filter(|n| matches!(n["kind"].as_str(), Some("function" | "method")))
        .filter_map(|n| Some((n["startLine"].as_u64()?, n["endLine"].as_u64()?)))
        .collect();
    let Some(sites) = file["unresolvedReferences"].as_array_mut() else {
        return;
    };
    let mut uses = BTreeMap::new();
    for (idx, site) in sites.iter().enumerate() {
        if site["referenceKind"] != "calls" {
            continue;
        }
        if let Some((receiver, _)) = site["referenceName"]
            .as_str()
            .and_then(|s| s.rsplit_once('.'))
        {
            if !receiver.contains('.') {
                uses.entry(receiver.to_owned())
                    .or_insert_with(Vec::new)
                    .push(idx);
            }
        }
    }
    if uses.is_empty() {
        return;
    }
    let mut declarations = BTreeMap::new();
    for (i, line) in source.lines().enumerate() {
        if line.encode_utf16().take(10001).count() > 10000 || line.trim_start().starts_with("//") {
            continue;
        }
        for m in DECL.captures_iter(line) {
            let receiver = m.get(1).unwrap().as_str();
            if !uses.contains_key(receiver) {
                continue;
            }
            let ty = m.get(2).or_else(|| m.get(3)).unwrap().as_str();
            declarations
                .entry(receiver)
                .or_insert_with(Vec::new)
                .push((i as u64 + 1, ty));
        }
    }
    for (name, indices) in uses {
        let Some(entries) = declarations.get(name.as_str()) else {
            continue;
        };
        for idx in indices {
            let site = &mut sites[idx];
            let Some(line) = site["line"].as_u64() else {
                continue;
            };
            let end = entries.partition_point(|(l, _)| *l <= line);
            let Some(&(decl, ty)) = entries[..end].last() else {
                continue;
            };
            if !scopes.iter().any(|&(start, finish)| {
                (start <= line && line <= finish) != (start <= decl && decl <= finish)
            }) {
                site["receiverType"] = ty.into();
            }
        }
    }
}

/// The TypeScript interface that a member belongs to.
fn interface<'a>(names: &Names<'a>, member: &Value) -> Option<&'a Value> {
    if !matches!(member["language"].as_str(), Some("typescript" | "tsx")) {
        return None;
    }
    let (owner, _) = member["qualifiedName"].as_str()?.rsplit_once("::")?;
    let path = member["filePath"].as_str().unwrap_or_default();
    let owners = names.within(owner.rsplit("::").next()?, path);
    owners.iter().copied().find(|n| {
        n["kind"] == "interface"
            && n["filePath"] == member["filePath"]
            && n["qualifiedName"] == owner
    })
}

/// Whether a method of an interface or an ambient class is only declared here.
pub(super) fn declared(names: &Names<'_>, member: &Value) -> bool {
    let path = member["filePath"].as_str().unwrap_or_default();
    path.ends_with(".d.ts") || interface(names, member).is_some()
}

/// Whether the interface of a member is not exported, so that no other file sees it.
fn private(names: &Names<'_>, member: &Value) -> bool {
    interface(names, member).is_some_and(|n| n["isExported"] != true)
}

pub(super) fn resolve<'a>(
    names: &Names<'a>,
    path: &str,
    language: &str,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let (receiver, method) = name.rsplit_once('.')?;
    if matches!(receiver.split('.').next()?, "Math" | "console" | "JSON")
        || !name.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return None;
    }
    if let Some(ty) = site["receiverType"].as_str() {
        let owner = ty.rsplit('.').next()?;
        let qualified = format!("{owner}::{method}");
        let matches = names.qualified(method, &qualified);
        let matches = matches.filter(|n| n["language"] == language);
        // Never redirect a known receiver to an unrelated same-named method.
        let own = names.within(method, path).iter().copied();
        let mut own = own.filter(|n| {
            n["kind"] == "method"
                && n["language"] == language
                && n["qualifiedName"] == qualified
                && n["filePath"] == path
        });
        let node = match own.next() {
            // Only the arguments tell the overloads of an interface apart.
            Some(node) if own.next().is_some() && interface(names, node).is_some() => return None,
            Some(node) => node,
            None => super::unique(matches).filter(|n| !private(names, n))?,
        };
        return Some(Hit {
            node,
            strategy: "instance-method",
            confidence: 0.9,
        });
    }
    methods::choose(names, path, language, receiver, method)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;
    #[test]
    fn receiver_does_not_escape_its_function() {
        let mut file = json!({"nodes":[{"kind":"function","startLine":1,"endLine":3}],
            "unresolvedReferences":[{"referenceKind":"calls","referenceName":"client.send","line":4}]});
        annotate_receivers(
            &mut file,
            "function run(client: Device) {\nclient.send();\n}\nclient.send();",
        );
        assert!(file["unresolvedReferences"][0]
            .get("receiverType")
            .is_none());
    }

    #[test]
    fn known_map_cannot_bind_to_unrelated_cache() {
        let mut file = json!({"nodes":[],"unresolvedReferences":[{"referenceKind":"calls","referenceName":"nodes.set","line":2}]});
        annotate_receivers(
            &mut file,
            "const nodes = new Map<string, Node>();\nnodes.set(id, node);",
        );
        let site = &file["unresolvedReferences"][0];
        assert_eq!(site["receiverType"], "Map");
        let cache = json!({"language":"typescript","kind":"method","name":"set","qualifiedName":"LRUCache::set"});
        assert!(resolve(
            &Names::from_iter([("set", vec![&cache])]),
            "a.ts",
            "typescript",
            site
        )
        .is_none());
    }
}
