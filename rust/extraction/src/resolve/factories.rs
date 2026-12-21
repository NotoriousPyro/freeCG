//! Factory call sites store a callee, never the inferred target. Rebind the
//! return declaration against the current snapshot on every resolution.
use super::{forward, identifier, nodes, quoted, script_module, unique, Hit, Names};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub fn annotate_factories(file: &mut Value, hints: Vec<codegraph_kernel::FactorySite>) {
    if hints.is_empty() {
        return;
    }
    let map: BTreeMap<_, _> = hints
        .iter()
        .map(|(l, c, r, f, a, module)| ((*l as u64, *c as u64, r.as_str()), (f, a, module)))
        .collect();
    for site in file["unresolvedReferences"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if site["referenceKind"] != "calls" {
            continue;
        }
        let Some((receiver, _)) = site["referenceName"]
            .as_str()
            .and_then(|n| n.split_once('.'))
        else {
            continue;
        };
        let key = (
            site["line"].as_u64().unwrap_or_default(),
            site["column"].as_u64().unwrap_or_default(),
            receiver,
        );
        if let Some((callee, awaited, module)) = map.get(&key) {
            site["factory"] = json!({"callee":callee,"awaited":awaited,"module":module});
        }
    }
}

// Resolve only a declaration local to the factory file or an explicit relative
// import. A repository-wide unique name is insufficient type evidence.
fn class<'a>(
    files: &'a super::Files,
    file: &'a Value,
    name: &str,
    lang: &str,
) -> Option<(&'a Value, &'a str)> {
    let mut local = nodes(file)
        .filter(|n| n["qualifiedName"] == name && n["kind"] == "class")
        .peekable();
    if local.peek().is_some() {
        return Some((file, unique(local)?["name"].as_str()?));
    }
    let path = nodes(file).find(|n| n["kind"] == "file")?["filePath"].as_str()?;
    let (import, original) = unique(nodes(file).filter(|n| n["kind"] == "import").filter_map(
        |n| {
            if let Some((original, _)) = super::named_binding(n, name) {
                return Some((n, original));
            }
            let clause = n["signature"]
                .as_str()?
                .strip_prefix("import ")?
                .trim_start();
            let (local, tail) = clause
                .strip_prefix("type ")
                .unwrap_or(clause)
                .split_once(" from ")?;
            (local == name && quoted(tail.trim_end_matches(';'))? == n["name"].as_str()?)
                .then_some((n, local))
        },
    ))?;
    let module = script_module(files, path, import["name"].as_str()?, lang)?;
    let (target, symbol) = forward::lookup(files, module, original, lang)?;
    (symbol["kind"] == "class").then_some((target, symbol["name"].as_str()?))
}

fn declared_result(node: &Value, awaited: bool) -> Option<&str> {
    let raw = node["returnType"]
        .as_str()
        .or_else(|| {
            node["signature"]
                .as_str()?
                .rsplit_once("):")
                .map(|(_, ty)| ty)
        })?
        .trim();
    let ty = if let Some(inner) = raw.strip_prefix("Promise<") {
        if !awaited {
            return None;
        }
        inner.strip_suffix('>')?.trim()
    } else {
        raw
    };
    identifier(ty).then_some(ty)
}

pub(super) fn resolve<'a>(
    names: &Names<'a>,
    files: &'a super::Files,
    file: &'a Value,
    path: &str,
    lang: &str,
    site: &'a Value,
) -> Option<Hit<'a>> {
    let (receiver, method) = site["referenceName"].as_str()?.split_once('.')?;
    let callee = site["factory"]["callee"].as_str()?;
    if callee == "default" {
        let module = script_module(files, path, site["factory"]["module"].as_str()?, lang)?;
        let exported = module["defaultExport"].as_str()?;
        let (provider, symbol) = forward::lookup(files, module, exported, lang)?;
        if symbol["kind"] != "class" {
            return None;
        }
        let qualified = format!("{}::{method}", symbol["name"].as_str()?);
        let node = unique(
            nodes(provider).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified),
        )?;
        if node["isStatic"] != true {
            return None;
        }
        if let Some(hit) = super::methods::choose(names, path, lang, receiver, method) {
            return std::ptr::eq(hit.node, node).then_some(hit);
        }
        let confidence = super::methods::corroborated(names, path, lang, receiver, method, node)?;
        return Some(Hit {
            node,
            strategy: "instance-method",
            confidence,
        });
    }
    let (provider, factory) = if let Some((owner, member)) = callee.split_once('.') {
        let (provider, ty) = if owner == "this" {
            let caller =
                nodes(file).find(|n| n["id"] == site["fromNodeId"] && n["kind"] == "method")?;
            (file, caller["qualifiedName"].as_str()?.rsplit_once("::")?.0)
        } else if let Some(spec) = site["factory"]["module"].as_str() {
            let module = script_module(files, path, spec, lang)?;
            let exported = if owner == "default" {
                module["defaultExport"].as_str()?
            } else {
                owner
            };
            let (provider, symbol) = forward::lookup(files, module, exported, lang)?;
            if symbol["kind"] != "class" {
                return None;
            }
            (provider, symbol["name"].as_str()?)
        } else {
            class(files, file, owner, lang)?
        };
        let qualified = format!("{ty}::{member}");
        let factory = unique(
            nodes(provider).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified),
        )?;
        if owner != "this" && factory["isStatic"] != true {
            return None;
        }
        (provider, factory)
    } else {
        if nodes(file).any(|n| n["kind"] == "import" && super::named_binding(n, callee).is_some()) {
            return None;
        }
        let factory = unique(
            nodes(file).filter(|n| n["kind"] == "function" && n["qualifiedName"] == callee),
        )?;
        (file, factory)
    };
    let result = declared_result(factory, site["factory"]["awaited"].as_bool()?)?;
    let (target, owner) = class(files, provider, result, lang)?;
    let qualified = format!("{owner}::{method}");
    let node =
        unique(nodes(target).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified))?;
    if node["isStatic"] == true {
        return None;
    }
    // Preserve the reference confidence only if its heuristic independently
    // selects this same declaration. Do not emit a conflicting candidate.
    let confidence = super::methods::corroborated(names, path, lang, receiver, method, node)?;
    Some(Hit {
        node,
        strategy: "instance-method",
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn returns_must_be_unambiguous_and_awaited() {
        let promise = json!({"signature":"(a: string): Promise<Client>"});
        assert_eq!(declared_result(&promise, true), Some("Client"));
        assert_eq!(declared_result(&promise, false), None);
        for ty in ["Client | null", "A & B", "Promise<Promise<A>>", "Client[]"] {
            assert_eq!(declared_result(&json!({"returnType":ty}), true), None);
        }
    }
}
