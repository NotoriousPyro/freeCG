// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Factory call sites store a callee, never the inferred target. Rebind the
//! return declaration against the current snapshot on every resolution.
use super::{forward, identifier, modules::Modules, nodes, quoted, unique, Hit, Names};
use crate::files::{FastMap, FastSet};
use crate::value::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub fn annotate_factories(file: &mut Value, hints: Vec<codegraph_kernel::FactorySite>) {
    if hints.is_empty() {
        return;
    }
    let mut map: BTreeMap<_, Vec<_>> = BTreeMap::new();
    // One position and name can denote two calls, as in a.f().f().
    let mut shapes: BTreeMap<_, &str> = BTreeMap::new();
    let mut types = crate::value::Map::new();
    let mut spaces = crate::value::Map::new();
    for (l, c, r, callee, awaited, module, nested) in &hints {
        if let (0, Some(end)) = (*l, nested) {
            let lines = spaces.entry(r.as_str()).or_insert_with(|| json!([]));
            if let Some(lines) = lines.as_array_mut() {
                lines.push(json!([c, end]));
            }
            continue;
        }
        if *l == 0 {
            // Merged declarations have no single text.
            types
                .entry(r.as_str())
                .and_modify(|text| *text = Value::Null)
                .or_insert(match callee.as_str() {
                    "" => Value::Null,
                    text => text.into(),
                });
            continue;
        }
        if callee.starts_with('[') {
            shapes
                .entry((*l as u64, *c as u64, r.as_str()))
                .and_modify(|shape| {
                    if *shape != callee {
                        *shape = "[]";
                    }
                })
                .or_insert(callee);
            continue;
        }
        let mut factory = json!({"callee":callee,"awaited":awaited,"module":module});
        if let Some(line) = nested {
            factory["declarationLine"] = json!(line);
        }
        map.entry((*l as u64, *c as u64, r.as_str()))
            .or_default()
            .push(factory);
    }
    if !spaces.is_empty() {
        file["spaces"] = spaces.into();
    }
    if !types.is_empty() {
        file["types"] = types.into();
    }
    for site in file["unresolvedReferences"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        let call = site["referenceKind"] == "calls";
        if !call && site["referenceKind"] == "imports" {
            continue;
        }
        let (line, column) = (
            site["line"].as_u64().unwrap_or_default(),
            site["column"].as_u64().unwrap_or_default(),
        );
        let Some(name) = site["referenceName"].as_str() else {
            continue;
        };
        let shape = shapes.get(&(line, column, name)).copied();
        let key = (line, column, name.split_once('.').map_or("", |(r, _)| r));
        let factory = map.get(&key).filter(|_| call);
        if let Some((first, others)) = factory.and_then(|found| found.split_first()) {
            let mut factory = first.clone();
            if !others.is_empty() {
                factory["others"] = others.into();
            }
            site["factory"] = factory;
        }
        if let Some(shape) = shape {
            site["shape"] = shape.into();
        }
    }
}

// Resolve only a declaration local to the factory file or an explicit relative
// import. A repository-wide unique name is insufficient type evidence.
pub(super) fn class<'a>(
    files: &Modules<'a>,
    file: &'a Value,
    name: &str,
    lang: &str,
) -> Option<(&'a Value, &'a str)> {
    let outline = files.outline(file);
    let mut local = outline
        .named(file, name)
        .filter(|n| n["kind"] == "class")
        .peekable();
    if local.peek().is_some() {
        return Some((file, unique(local)?["name"].as_str()?));
    }
    let path = outline.file(file)?["filePath"].as_str()?;
    let (import, original, mode) = unique(
        outline
            .bound(file, name)
            .filter(|(.., mode)| *mode != super::Binding::Namespace),
    )?;
    let default = matches!(mode, super::Binding::Default | super::Binding::DefaultType);
    let module = files.find(path, import["name"].as_str()?, lang)?;
    let original = if default {
        module["defaultExport"].as_str()?
    } else {
        original
    };
    exported_class(files, module, original, lang)
}

fn exported_class<'a>(
    files: &Modules<'a>,
    module: &'a Value,
    name: &str,
    lang: &str,
) -> Option<(&'a Value, &'a str)> {
    let (target, symbol) = forward::lookup(files, module, name, lang)?;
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

type Class<'a> = (usize, &'a str);

fn address(file: &Value) -> usize {
    std::ptr::from_ref(file).addr()
}

/// Classes above one class.
#[derive(Default)]
struct Reach<'a> {
    classes: FastSet<Class<'a>>,
    /// A parent that cannot be bound but shares a project name.
    uncertain: bool,
}

/// Classes above the owners of all methods with one name.
#[derive(Default)]
struct Above<'a> {
    classes: FastMap<Class<'a>, usize>,
    uncertain: usize,
}

/// Made by the first thread that asks. The others wait for it.
type Shared<T> = Arc<OnceLock<T>>;

/// Which methods a derived class can replace. All threads share one, because the
/// owners of a name can be thousands of classes.
#[derive(Default)]
pub(super) struct Overrides<'a> {
    reach: Mutex<FastMap<(Class<'a>, &'a str), Arc<Reach<'a>>>>,
    above: Mutex<FastMap<(&'a str, &'a str), Shared<Above<'a>>>>,
}

impl<'a> Overrides<'a> {
    fn reach(
        &self,
        names: &Names<'a>,
        files: &Modules<'a>,
        lang: &'a str,
        start: (&'a Value, &'a str),
    ) -> Arc<Reach<'a>> {
        let key = ((address(start.0), start.1), lang);
        // The map is whole even if a thread stopped while it held the lock.
        let all = || self.reach.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = all().get(&key) {
            return known.clone();
        }
        let mut reach = Reach::default();
        let mut pending = vec![start];
        let mut visited = FastSet::default();
        while let Some((file, name)) = pending.pop() {
            if !visited.insert((address(file), name)) {
                continue;
            }
            for parent in files.outline(file).parents(file, name) {
                match class(files, file, parent, lang) {
                    Some((provider, name)) => {
                        reach.classes.insert((address(provider), name));
                        pending.push((provider, name));
                    }
                    None => reach.uncertain |= names.contains_key(parent),
                }
            }
        }
        let reach = Arc::new(reach);
        all().insert(key, reach.clone());
        reach
    }

    /// A runtime check can narrow a declared type to a derived class. If one
    /// of them overrides the method, the declaration alone is insufficient. A
    /// class with an uncertain parent can derive from any other.
    pub(super) fn overridden(
        &self,
        names: &Names<'a>,
        files: &Modules<'a>,
        lang: &'a str,
        method: &'a Value,
    ) -> bool {
        let owner = |n: &'a Value| {
            let file = files.get(n["filePath"].as_str()?)?;
            Some((file, n["qualifiedName"].as_str()?.rsplit_once("::")?.0))
        };
        let (Some(name), Some(target)) = (method["name"].as_str(), owner(method)) else {
            return true;
        };
        let Some(candidates) = names.get(name).filter(|_| super::indexed(method)) else {
            return true;
        };
        let methods = |n: &&'a Value| n["kind"] == "method";
        let above = {
            let mut all = self.above.lock().unwrap_or_else(PoisonError::into_inner);
            all.entry((name, lang)).or_default().clone()
        };
        let above = above.get_or_init(|| {
            let mut above = Above::default();
            for start in candidates.iter().copied().filter(methods).filter_map(owner) {
                let reach = self.reach(names, files, lang, start);
                above.uncertain += usize::from(reach.uncertain);
                for class in &reach.classes {
                    *above.classes.entry(*class).or_default() += 1;
                }
            }
            above
        });
        let class = (address(target.0), target.1);
        let mut found = above.uncertain + above.classes.get(&class).copied().unwrap_or_default();
        if methods(&method) {
            let own = self.reach(names, files, lang, target);
            found -= usize::from(own.uncertain) + usize::from(own.classes.contains(&class));
        }
        found > 0
    }
}

/// Class whose instances (or, for a default import, whose static side) the
/// recorded evidence denotes.
fn receiver_class<'a>(
    files: &Modules<'a>,
    file: &'a Value,
    path: &str,
    lang: &'a str,
    site: &Value,
    evidence: &Value,
) -> Option<(&'a Value, &'a str)> {
    let callee = evidence["callee"].as_str()?;
    let module = match evidence["module"].as_str() {
        Some(spec) => Some(files.find(path, spec, lang)?),
        None => None,
    };
    if let Some(name) = callee.strip_prefix("new ") {
        let mut bound = files.outline(file).bound(file, name);
        if bound.any(|(.., mode)| mode.type_only()) {
            return None;
        }
        return class(files, file, name, lang);
    }
    if let Some(name) = callee.strip_prefix("type ") {
        return match module {
            Some(module) => exported_class(files, module, name, lang),
            None => class(files, file, name, lang),
        };
    }
    if callee == "default" {
        let module = module?;
        return exported_class(files, module, module["defaultExport"].as_str()?, lang);
    }
    let (provider, factory) = if let Some((owner, member)) = callee.split_once('.') {
        let (provider, ty) = if owner == "this" {
            let caller =
                nodes(file).find(|n| n["id"] == site["fromNodeId"] && n["kind"] == "method")?;
            (file, caller["qualifiedName"].as_str()?.rsplit_once("::")?.0)
        } else if let Some(module) = module {
            let exported = if owner == "default" {
                module["defaultExport"].as_str()?
            } else {
                owner
            };
            exported_class(files, module, exported, lang)?
        } else {
            class(files, file, owner, lang)?
        };
        let qualified = format!("{ty}::{member}");
        let factory = unique(
            files
                .outline(provider)
                .named(provider, &qualified)
                .filter(|n| n["kind"] == "method"),
        )?;
        if owner != "this" && factory["isStatic"] != true {
            return None;
        }
        (provider, factory)
    } else if let Some(line) = evidence["declarationLine"].as_u64() {
        let factory =
            unique(nodes(file).filter(|n| {
                n["kind"] == "function" && n["name"] == callee && n["startLine"] == line
            }))?;
        (file, factory)
    } else {
        let outline = files.outline(file);
        if outline.bound(file, callee).next().is_some() {
            return None;
        }
        let factory = unique(
            outline
                .named(file, callee)
                .filter(|n| n["kind"] == "function"),
        )?;
        (file, factory)
    };
    let (spec, result) = declared_result(factory, evidence["awaited"].as_bool()?)?;
    let Some(spec) = spec else {
        // A nested declaration may have local type aliases invisible to file lookup.
        if evidence.get("declarationLine").is_some() {
            return None;
        }
        return class(files, provider, result, lang);
    };
    // The annotation is relative to the factory declaration, even when
    // the caller imports that factory through another directory.
    let module = files.find(factory["filePath"].as_str()?, spec, lang)?;
    if module["inlineDefault"] == true
        && module["defaultExport"] == result
        && !module["localExports"]
            .as_array()
            .is_some_and(|exports| exports.iter().any(|name| name == result))
    {
        return None;
    }
    exported_class(files, module, result, lang)
}

pub(super) fn resolve<'a>(
    words: &mut super::methods::Words<'a>,
    names: &Names<'a>,
    files: &Modules<'a>,
    file: &'a Value,
    path: &str,
    lang: &'a str,
    site: &Value,
) -> Option<Hit<'a>> {
    let (receiver, method) = site["referenceName"].as_str()?.split_once('.')?;
    let evidence = &site["factory"];
    let (target, owner) = receiver_class(files, file, path, lang, site, evidence)?;
    // Every assignment to a variable must agree on one class.
    for other in evidence["others"].as_array().into_iter().flatten() {
        let (provider, name) = receiver_class(files, file, path, lang, site, other)?;
        if !std::ptr::eq(provider, target) || name != owner {
            return None;
        }
    }
    let qualified = format!("{owner}::{method}");
    let node = unique(
        files
            .outline(target)
            .named(target, &qualified)
            .filter(|n| n["kind"] == "method"),
    )?;
    let callee = evidence["callee"].as_str()?;
    if (node["isStatic"] == true) != (callee == "default") {
        return None;
    }
    // A class named by the source can also match the receiver's own name.
    if callee == "default" || callee.starts_with("new ") || callee.starts_with("type ") {
        if let Some(hit) = super::methods::choose(names, path, lang, receiver, method) {
            return std::ptr::eq(hit.node, node).then_some(hit);
        }
    }
    // Preserve the reference confidence only if its heuristic independently
    // selects this same declaration.
    let confidence = words
        .corroborated(names, path, lang, receiver, method, node)
        .unwrap_or(0.9);
    Some(Hit {
        node,
        strategy: "instance-method",
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn project(files: &[(&str, &str)]) -> super::super::Files {
        files
            .iter()
            .map(|(path, source)| {
                let data = crate::local::Extractor::Native
                    .extract_for_resolution(path, "typescript", source)
                    .unwrap();
                ((*path).to_owned(), data)
            })
            .collect()
    }

    /// Target file and class method of every resolved call spelled `name`.
    fn targets(files: &super::super::Files, name: &str) -> Vec<String> {
        let edges = super::super::resolve(files).edges;
        edges
            .iter()
            .filter(|e| e["metadata"]["refName"] == name)
            .map(|e| {
                let node = files
                    .values()
                    .flat_map(nodes)
                    .find(|n| n["id"] == e["target"])
                    .unwrap();
                format!(
                    "{}:{}",
                    node["filePath"].as_str().unwrap(),
                    node["qualifiedName"].as_str().unwrap()
                )
            })
            .collect()
    }

    const SESSION: &str = "export class Session { stop() {} }";
    const DAEMON: &str = "import { Session } from './session';
class Daemon {
  private clients = new Set<Session>();
  close() { for (const session of [...this.clients]) { session.stop(); } }
}";

    #[test]
    fn set_elements_follow_the_import_not_a_shared_class_or_method_name() {
        let hit = ["session.ts:Session::stop"];
        let call = |files: &[(&str, &str)]| targets(&project(files), "session.stop");
        let main = ("main.ts", DAEMON);
        assert_eq!(call(&[main, ("session.ts", SESSION)]), hit);
        // Unrelated classes with the same method, including derived ones.
        let transport = "class Base { stop() {} } export class Pipe extends Base { stop() {} }";
        assert_eq!(
            call(&[main, ("session.ts", SESSION), ("pipe.ts", transport)]),
            hit
        );
        // Another class called Session is never a substitute.
        assert!(call(&[main, ("other.ts", SESSION)]).is_empty());
        assert!(call(&[
            main,
            ("session.ts", "export class Session { start() {} }"),
            ("other.ts", SESSION)
        ])
        .is_empty());
        for source in [
            "export class Session { static stop() {} }",
            "export interface Session { stop(): void }",
        ] {
            assert!(call(&[main, ("session.ts", source)]).is_empty());
        }
        // An instanceof check could select the override.
        for derived in [
            "import { Session } from './session'; export class Fast extends Session { stop() {} }",
            "import { Session as S } from './session'; class Mid extends S {} export class Fast extends Mid { stop() {} }",
        ] {
            assert!(call(&[main, ("session.ts", SESSION), ("fast.ts", derived)]).is_empty());
        }
    }

    #[test]
    fn same_named_classes_do_not_satisfy_competing_assignments() {
        let main = "import { Client } from './a';
import { make } from './b';
import { Client as Twin } from './b';
class Host {
  constructor(private spare: Client | null, private twin: Twin | null) {}
  private async open(): Promise<Client> { return null as any; }
  async run() { let item = await this.open(); if (x) { item = this.spare; } item.send(); }
}";
        let client = "export class Client { send() {} }";
        let call = |main: &str| {
            targets(
                &project(&[("main.ts", main), ("a.ts", client), ("b.ts", client)]),
                "item.send",
            )
        };
        // The receiver name matches neither owner, but both assignments have
        // the type that a.ts exports.
        assert_eq!(call(main), ["a.ts:Client::send"]);
        assert!(call(&main.replace("this.spare", "this.twin")).is_empty());
        let call = |main: &str| {
            targets(
                &project(&[
                    ("main.ts", main),
                    ("a.ts", client),
                    ("b.ts", "export class Client { other() {} }"),
                ]),
                "item.send",
            )
        };
        assert_eq!(call(main), ["a.ts:Client::send"]);
        assert!(call(&main.replace("this.spare", "this.twin")).is_empty());
        assert!(call(&main.replace("this.spare", "anything")).is_empty());
    }

    #[test]
    fn module_namespace_parameter_and_branch_results_resolve() {
        let store = "export class Store { static async open(): Promise<Store> { return new Store(); } list() {} }";
        let files = |main: &str| project(&[("main.ts", main), ("store.ts", store)]);
        for main in [
            "async function f() { const mod = await import('./store'); const s = await mod.Store.open(); s.list(); }",
            "import { Store } from './store'; async function f(deps: { open: () => Promise<Store> }) { const s = await deps.open(); s.list(); }",
            "import type { Store } from './store'; let shared: Store | null = null; function f() { const s = shared; s.list(); }",
            "let s: InstanceType<typeof import('./store').Store> | null = null; function f() { s.list(); }",
            "import { Store } from './store'; async function other(): Promise<import('./store').Store> { return null as any; } async function f() { let s; if (x) { s = await other(); } else { s = await Store.open(); } s.list(); }",
        ] {
            assert_eq!(targets(&files(main), "s.list"), ["store.ts:Store::list"], "{main}");
            for (from, to) in [("list()", "gone()"), ("list()", "static list()")] {
                let changed = project(&[("main.ts", main), ("store.ts", &store.replace(from, to))]);
                assert!(targets(&changed, "s.list").is_empty(), "{main}");
            }
        }
        // One branch has no declared result.
        let main = "import { Store } from './store'; async function other() { return null as any; } async function f() { let s; if (x) { s = await other(); } else { s = await Store.open(); } s.list(); }";
        assert!(targets(&files(main), "s.list").is_empty());
    }

    #[test]
    fn default_type_import_uses_the_default_export() {
        let main = "import type Client from './api';
let shared: Client | null = null;
function f() { const c = shared; c.send(); }";
        let call = |api: &str| targets(&project(&[("main.ts", main), ("api.ts", api)]), "c.send");
        assert_eq!(
            call("export class Client { send() {} }\nexport default Client;"),
            ["api.ts:Client::send"]
        );
        // The module also exports an unrelated class with the local name.
        assert!(call("export class Client { send() {} }\nexport class Wire { read() {} }\nexport default Wire;").is_empty());
        assert!(call("export class Client { send() {} }").is_empty());
    }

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
