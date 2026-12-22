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
        .map(|(l, c, r, f, a, module, nested)| {
            ((*l as u64, *c as u64, r.as_str()), (f, a, module, nested))
        })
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
        if let Some((callee, awaited, module, nested)) = map.get(&key).copied() {
            site["factory"] = json!({"callee":callee,"awaited":awaited,"module":module});
            if let Some(line) = nested {
                site["factory"]["declarationLine"] = json!(line);
            }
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

// A null alternative supplies no methods. Use the single concrete class
// for navigation only, without inferring that the call is safe at runtime.
fn declared_result(node: &Value, awaited: bool) -> Option<(Option<&str>, &str)> {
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
    let ty = match ty.split_once('|') {
        Some((left, right)) if right.trim() == "null" => left.trim(),
        Some((left, right)) if left.trim() == "null" => right.trim(),
        Some(_) => return None,
        None => ty,
    };
    if let Some(import) = ty.strip_prefix("import(") {
        let (spec, name) = import.rsplit_once(").")?;
        return identifier(name).then_some((Some(quoted(spec.trim())?), name));
    }
    (identifier(ty) && ty != "null").then_some((None, ty))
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
    let constructor = callee.strip_prefix("new ");
    if constructor.is_some() || callee == "default" {
        let (target, owner) = if let Some(name) = constructor {
            if nodes(file).filter(|n| n["kind"] == "import").any(|n| {
                super::named_binding(n, name).is_some_and(|(_, mode)| mode != super::Binding::Value)
            }) {
                return None;
            }
            class(files, file, name, lang)?
        } else {
            let module = script_module(files, path, site["factory"]["module"].as_str()?, lang)?;
            let exported = module["defaultExport"].as_str()?;
            let (provider, symbol) = forward::lookup(files, module, exported, lang)?;
            if symbol["kind"] != "class" {
                return None;
            }
            (provider, symbol["name"].as_str()?)
        };
        let qualified = format!("{owner}::{method}");
        let node = unique(
            nodes(target).filter(|n| n["kind"] == "method" && n["qualifiedName"] == qualified),
        )?;
        let expect_static = callee == "default";
        if (node["isStatic"] == true) != expect_static {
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
    } else if let Some(line) = site["factory"]["declarationLine"].as_u64() {
        let factory =
            unique(nodes(file).filter(|n| {
                n["kind"] == "function" && n["name"] == callee && n["startLine"] == line
            }))?;
        (file, factory)
    } else {
        if nodes(file).any(|n| n["kind"] == "import" && super::named_binding(n, callee).is_some()) {
            return None;
        }
        let factory = unique(
            nodes(file).filter(|n| n["kind"] == "function" && n["qualifiedName"] == callee),
        )?;
        (file, factory)
    };
    let (spec, result) = declared_result(factory, site["factory"]["awaited"].as_bool()?)?;
    let (target, owner) = if let Some(spec) = spec {
        // The annotation is relative to the factory declaration, even when
        // the caller imports that factory through another directory.
        let module = script_module(files, factory["filePath"].as_str()?, spec, lang)?;
        let (target, symbol) = forward::lookup(files, module, result, lang)?;
        if symbol["kind"] != "class"
            || (module["inlineDefault"] == true
                && module["defaultExport"] == result
                && !module["localExports"]
                    .as_array()
                    .is_some_and(|exports| exports.iter().any(|name| name == result)))
        {
            return None;
        }
        (target, symbol["name"].as_str()?)
    } else {
        // A nested declaration may have local type aliases invisible to file lookup.
        if site["factory"].get("declarationLine").is_some() {
            return None;
        }
        class(files, provider, result, lang)?
    };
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
    fn map_lookup_rebinds_the_value_method_on_each_snapshot() {
        use crate::local::Extractor;
        let parse = |source: &str| {
            Extractor::Native
                .extract_for_resolution("main.ts", "typescript", source)
                .unwrap()
        };
        for (method, expected) in [("tick() {}", 1), ("static tick() {}", 0), ("stop() {}", 0)] {
            let data = parse(&format!(
                "class Watcher {{ {method} }}
                 const live = new Map<string, Watcher>();
                 function fire() {{ const w = live.get('a'); if (w) w.tick(); }}"
            ));
            let files = super::super::Files::from([("main.ts".into(), data)]);
            let links = super::super::resolve(&files);
            let hits = links
                .edges
                .iter()
                .filter(|e| e["metadata"]["refName"] == "w.tick");
            assert_eq!(hits.count(), expected, "{method}");
        }
    }

    #[test]
    fn nullable_constructor_rebinds_only_the_imported_class() {
        use crate::local::Extractor;
        let parse = |path: &str, source: &str| {
            Extractor::Native
                .extract_for_resolution(path, "typescript", source)
                .unwrap()
        };
        let caller = parse(
            "main.ts",
            "import { Service } from './api';
function run(ok: boolean) { const x = ok ? new Service() : null; x?.warm(); }",
        );
        let mut files = super::super::Files::from([("main.ts".into(), caller)]);
        for (source, count) in [
            ("export class Service { warm() {} }", 1),
            ("export class Service { static warm() {} }", 0),
            ("export class Other { warm() {} }", 0),
        ] {
            files.insert("api.ts".into(), parse("api.ts", source));
            assert_eq!(
                super::super::resolve(&files)
                    .edges
                    .iter()
                    .filter(|e| e["metadata"]["refName"] == "x.warm")
                    .count(),
                count
            );
        }
    }

    #[test]
    fn type_only_imports_cannot_construct_instances() {
        use crate::local::Extractor;
        let parse = |path: &str, source: &str| {
            Extractor::Native
                .extract_for_resolution(path, "typescript", source)
                .unwrap()
        };
        let api = parse("api.ts", "export class Service { warm() {} }");
        for import in [
            "import type {Service}",
            "import {type Service}",
            "import type Service",
        ] {
            let source = format!("{import} from './api';\nfunction run(ok: boolean) {{ const x = ok ? new Service() : null; x?.warm(); }}");
            let caller = parse("main.ts", &source);
            let files = super::super::Files::from([
                ("api.ts".into(), api.clone()),
                ("main.ts".into(), caller),
            ]);
            assert!(
                !super::super::resolve(&files)
                    .edges
                    .iter()
                    .any(|e| e["metadata"]["refName"] == "x.warm"),
                "{import}"
            );
        }
    }

    #[test]
    fn nested_factory_follows_only_the_visible_provider() {
        use crate::local::Extractor;
        let parse = |path: &str, source: &str| {
            Extractor::Native
                .extract_for_resolution(path, "typescript", source)
                .unwrap()
        };
        let source = r#"async function run() {
          const client = await create();
          if (client) client.send();
          async function create(): Promise<import('./api').Client | null> { return null; }
          async function masked(create: any) { const x = await create(); x.send(); }
        }"#;
        let caller = parse("src/use.ts", source);
        let mut files = super::super::Files::from([("src/use.ts".into(), caller)]);
        let sent = |files: &super::super::Files| {
            super::super::resolve(files)
                .edges
                .iter()
                .filter(|e| {
                    e["metadata"]["refName"]
                        .as_str()
                        .is_some_and(|s| s.ends_with(".send"))
                })
                .count()
        };
        let path = "src/api.ts";
        let api = parse(path, "export class Client { send() {} }");
        files.insert(path.into(), api.clone());
        assert_eq!(sent(&files), 1);
        files.insert(
            path.into(),
            parse(path, "export class Client { receive() {} }"),
        );
        assert_eq!(sent(&files), 0);
        files.remove(path);
        assert_eq!(sent(&files), 0);
        files.insert(path.into(), api);
        assert_eq!(sent(&files), 1);
    }

    #[test]
    fn returns_must_be_unambiguous_and_awaited() {
        let promise = json!({"signature":"(a: string): Promise<Client>"});
        assert_eq!(declared_result(&promise, true), Some((None, "Client")));
        assert_eq!(declared_result(&promise, false), None);
        for ty in [
            "Promise<import('./api').Client | null>",
            "Promise<null | import('./api').Client>",
        ] {
            let node = json!({"signature":format!("(): {ty}")});
            assert_eq!(
                declared_result(&node, true),
                Some((Some("./api"), "Client"))
            );
            assert_eq!(declared_result(&node, false), None);
        }
        for ty in [
            "Client | Other",
            "null",
            "import(path).Client",
            "import('./api').Client | null | Other",
            "import('./api').ns.Client",
            "A & B",
            "Promise<Promise<A>>",
            "Client[]",
        ] {
            assert_eq!(declared_result(&json!({"returnType":ty}), true), None);
        }
    }
}
