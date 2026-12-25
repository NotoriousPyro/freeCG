// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Snapshot half of server framework support: link the handler sites that
//! `crate::server` recorded, and give ordinary edges the reference's framework
//! metadata when its resolver picks the same target.
//!
//! Handlers follow annotations, imports, packages and types. The reference
//! mostly looks up the last identifier by name. When only a name is known and
//! it is not unique, the site stays unresolved.
mod bridge;
mod go;
mod labels;
mod php;
mod python;
mod ruby;
mod rust;

use super::{nodes, unique, Files, Hit, Ids, Link, Links};
use crate::parallel;
use crate::value::{json, Value};
use labels::{Labels, Verdict};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

type Found<'a> = Option<(&'a Value, Option<(&'static str, f64)>)>;

/// SwiftUI and UIKit nodes that repeat a parsed declaration.
pub(super) fn twin(node: &Value) -> bool {
    node["language"] == "swift"
        && node["id"].as_str().is_some_and(|id| {
            ["view:", "app:", "viewcontroller:", "uiview:"]
                .iter()
                .any(|p| id.starts_with(p))
        })
}

fn text<'v>(value: &'v Value, key: &str) -> &'v str {
    value[key].as_str().unwrap_or_default()
}

fn callable(node: &Value) -> bool {
    matches!(node["kind"].as_str(), Some("function" | "method"))
}

fn is_type(node: &Value) -> bool {
    matches!(
        node["kind"].as_str(),
        Some("class" | "struct" | "interface" | "enum" | "trait" | "protocol")
    ) && !twin(node)
}

/// Spring ignores case, dashes and underscores in configuration keys.
fn canonical(key: &str) -> String {
    key.to_lowercase().replace(['-', '_'], "")
}

/// The directory above `src`, one per module of a build.
fn module(path: &str) -> &str {
    path.split_once("src/").map_or("", |(root, _)| root)
}

struct Context<'a> {
    files: &'a Files,
    labels: Labels<'a>,
    /// Configuration declarations by canonical key.
    keys: BTreeMap<String, Vec<&'a Value>>,
    /// Swift methods by the Objective-C selector they are exposed as.
    exposed: BTreeMap<&'a str, Vec<(&'a str, &'a Value)>>,
    /// Programs by the CICS transaction ids they declare.
    transactions: BTreeMap<String, Vec<&'a Value>>,
}

impl<'a> Context<'a> {
    fn new(files: &'a Files) -> Self {
        let mut keys: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut exposed: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut transactions: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let value = crate::server::re!(r#"(?i)\bVALUE\s+['"]([A-Za-z0-9$#@]{1,4})['"]"#);
        let all: Vec<_> = files.values().collect();
        let programs = parallel::map(&all, |file| {
            nodes(file).find(|n| n["kind"] == "module" && n["language"] == "cobol")
        });
        for ((path, file), program) in files.iter().zip(programs) {
            let hints = &file["server"];
            for selector in hints["selectors"].as_array().into_iter().flatten() {
                let name = selector[0].as_str().unwrap_or_default();
                exposed.entry(name).or_default().push((path, &selector[1]));
            }
            if hints.is_object() {
                for node in nodes(file).filter(|n| text(n, "id").starts_with("spring-config:")) {
                    let key = canonical(text(node, "qualifiedName"));
                    keys.entry(key).or_default().push(node);
                }
            }
            let Some(program) = program else {
                continue;
            };
            let owned: BTreeSet<_> = nodes(file)
                .filter(|n| matches!(text(n, "kind"), "variable" | "field" | "constant"))
                .filter(|n| text(n, "name").to_uppercase().contains("TRAN"))
                .filter_map(|n| Some(value.captures(text(n, "signature"))?[1].to_uppercase()))
                .collect();
            for id in owned {
                transactions.entry(id).or_default().push(program);
            }
        }
        Self {
            files,
            labels: Labels::new(files),
            keys,
            exposed,
            transactions,
        }
    }

    fn named(&self, name: &str, language: &str) -> impl Iterator<Item = &'a Value> + '_ {
        let language = language.to_owned();
        self.labels
            .pool(name)
            .iter()
            .copied()
            .filter(move |n| n["language"] == *language)
    }

    fn node(&self, path: &str, id: &Value) -> Option<&'a Value> {
        nodes(self.files.get(path)?).find(|n| n["id"] == *id)
    }

    /// The only callable with this qualified name in the whole snapshot.
    fn member(&self, qualified: &str, language: &str) -> Option<&'a Value> {
        let name = qualified.rsplit("::").next()?;
        unique(
            self.named(name, language)
                .filter(|n| callable(n) && n["qualifiedName"] == qualified),
        )
    }

    fn package(&self, node: &Value) -> Option<&'a str> {
        let file = self.files.get(text(node, "filePath"))?;
        file["server"]["package"]
            .as_str()
            .or_else(|| unique(nodes(file).filter(|n| n["kind"] == "namespace"))?["name"].as_str())
    }

    fn spring(&self, path: &str, hint: &Value) -> Found<'a> {
        if let Some(node) = self.node(path, &hint["handler"]) {
            return Some((node, None));
        }
        let key = canonical(hint["key"].as_str()?);
        let tree = hint["tree"] == true;
        let mut keys = self.keys.get(&key).cloned().unwrap_or_default();
        if tree {
            let below = format!("{key}.");
            let nested = self.keys.range(below.clone()..);
            keys.extend(
                nested
                    .take_while(|(k, _)| k.starts_with(&below))
                    .flat_map(|(_, n)| n),
            );
        }
        // A key in another module's resources is only used when this module
        // does not declare it and no two modules compete for it.
        let home = |n: &&Value| module(text(n, "filePath")) == module(path);
        if keys.iter().any(home) {
            keys.retain(home);
        } else if keys
            .iter()
            .any(|n| module(text(n, "filePath")) != module(text(keys[0], "filePath")))
        {
            return None;
        }
        let confidence = match (tree, keys.len()) {
            (true, _) => 0.85,
            (false, 1) => 0.9,
            _ => 0.75,
        };
        let best = keys.into_iter().min_by_key(|n| {
            let path = text(n, "filePath");
            let base = path.rsplit('/').next().unwrap_or_default().to_lowercase();
            let stem = base.split('.').next().unwrap_or_default();
            let rank = if tree {
                canonical(text(n, "qualifiedName")).len()
            } else {
                base.len() + usize::from(!matches!(stem, "application" | "bootstrap")) * 1000
            };
            (rank, path, n["startLine"].as_u64())
        })?;
        Some((best, Some(("framework", confidence))))
    }

    fn aspnet(&self, path: &str, site: &Value, hint: &Value) -> Found<'a> {
        if let Some(node) = self.node(path, &hint["handler"]) {
            return Some((node, None));
        }
        let expr = hint["expr"].as_str()?;
        let Some((owner, name)) = expr.rsplit_once('.') else {
            let line = site["line"].as_u64()?;
            let file = self.files.get(path)?;
            let scope = nodes(file)
                .filter(|n| is_type(n) && n["startLine"].as_u64().is_some_and(|l| l <= line))
                .filter(|n| n["endLine"].as_u64().is_some_and(|l| l >= line))
                .max_by_key(|n| n["startLine"].as_u64())?;
            let qualified = format!("{}::{expr}", text(scope, "qualifiedName"));
            return Some((self.member(&qualified, "csharp")?, None));
        };
        let class = owner.rsplit('.').next()?;
        let owners: BTreeSet<_> = self
            .named(class, "csharp")
            .filter(|n| is_type(n))
            .map(|n| text(n, "qualifiedName"))
            .filter(|q| !owner.contains('.') || q.replace("::", ".").ends_with(owner))
            .collect();
        let owner = unique(owners.into_iter())?;
        Some((self.member(&format!("{owner}::{name}"), "csharp")?, None))
    }

    fn play(&self, hint: &Value) -> Found<'a> {
        let (package, class) = hint["class"].as_str()?.rsplit_once('.')?;
        let method = hint["method"].as_str()?;
        let owner = unique(
            ["scala", "java"]
                .iter()
                .flat_map(|l| self.named(class, l))
                .filter(|n| n["kind"] == "class" && self.package(n) == Some(package)),
        )?;
        let qualified = format!("{}::{method}", text(owner, "qualifiedName"));
        let file = self.files.get(text(owner, "filePath"))?;
        let node = unique(nodes(file).filter(|n| callable(n) && n["qualifiedName"] == qualified))?;
        Some((node, Some(("framework", 0.9))))
    }

    fn vapor(&self, path: &str, site: &Value, hint: &Value) -> Found<'a> {
        let expr = hint["expr"].as_str()?;
        let bare = expr.strip_prefix("self.").unwrap_or(expr);
        if bare.contains('.') {
            let (root, name) = bare.split_once('.')?;
            if name.contains('.') || root.is_empty() {
                return None;
            }
            let owner = unique(
                self.named(hint["type"].as_str()?, "swift")
                    .filter(|n| is_type(n)),
            )?;
            let qualified = format!("{}::{name}", text(owner, "qualifiedName"));
            return Some((self.member(&qualified, "swift")?, None));
        }
        let line = site["line"].as_u64()?;
        let file = self.files.get(path)?;
        let scope = nodes(file)
            .filter(|n| is_type(n) && n["startLine"].as_u64().is_some_and(|l| l <= line))
            .filter(|n| n["endLine"].as_u64().is_some_and(|l| l >= line))
            .max_by_key(|n| n["startLine"].as_u64());
        if let Some(scope) = scope {
            let qualified = format!("{}::{bare}", text(scope, "qualifiedName"));
            if let Some(node) = self.member(&qualified, "swift") {
                return Some((node, None));
            }
        }
        if expr != bare {
            return None;
        }
        let functions = || {
            self.named(bare, "swift")
                .filter(|n| n["kind"] == "function" && n["qualifiedName"] == bare)
        };
        let node = unique(functions().filter(|n| n["filePath"] == path))
            .or_else(|| unique(functions()))?;
        Some((node, None))
    }

    fn handler(&self, go: &go::Packages, path: &str, site: &Value) -> Found<'a> {
        let hint = &site["hint"];
        match text(site, "framework") {
            "spring" => self.spring(path, hint),
            "aspnet" => self.aspnet(path, site, hint),
            "play" => self.play(hint),
            "vapor" => self.vapor(path, site, hint),
            "django" | "flask" | "fastapi" => self.python(path, hint),
            "rails" => self.rails(path, hint),
            "laravel" => self.laravel(path, hint),
            "drupal" => self.drupal(site),
            "go" => self.go(go, path, site),
            "rust" => self.rust(path, hint),
            _ => None,
        }
    }

    /// Framework meaning of a reference that the language resolvers left.
    fn leftover(&self, path: &str, site: &Value) -> Found<'a> {
        let name = site["referenceName"].as_str()?;
        let calls = site["referenceKind"] == "calls";
        if let Some(id) = name.strip_prefix("cics-transid:") {
            return self.transaction(id);
        }
        let active = |framework| self.labels.active(framework);
        match path.rsplit('.').next()? {
            "swift" if calls => self
                .view(path, site, name)
                .or_else(|| self.swift_call(name)),
            "m" | "mm" if calls => self.objc_call(name),
            "php" if calls && active("laravel") => self.model(path, name),
            "rb" if active("rails") => self.constant(site, name),
            "py" if calls && name.ends_with("_iterable_class") && active("django") => {
                self.iterable()
            }
            _ => None,
        }
    }

    /// An extension has the kind of a class, but its type can be outside.
    fn extends(&self, node: &Value) -> bool {
        let file = self.files.get(text(node, "filePath"));
        let defs = file.and_then(|f| f["nominal"]["defs"].as_array());
        defs.into_iter().flatten().any(|d| {
            d["k"] == "ext" && d["l"][0] == node["startLine"] && d["l"][1] == node["startColumn"]
        })
    }

    /// `HomeView()` builds the one type of that name.
    fn view(&self, path: &str, site: &Value, name: &str) -> Found<'a> {
        let types = self.named(name, "swift").filter(|n| is_type(n));
        if !name.starts_with(|c: char| c.is_ascii_uppercase())
            || !["swiftui", "uikit", "vapor"]
                .iter()
                .any(|f| self.labels.active(f))
        {
            return None;
        }
        let only = unique(types.filter(|n| !self.extends(n)))?;
        if only["qualifiedName"] != name || only["kind"] == "protocol" {
            return None;
        }
        let verdict = self.labels.verdict(path, "swift", site)?;
        let same = std::ptr::eq(verdict.node, only)
            || twin(verdict.node) && verdict.node["filePath"] == only["filePath"];
        same.then_some((verdict.node, Some((verdict.strategy, verdict.confidence))))
    }

    /// CICS starts the program whose TRAN* item declares the transaction id.
    fn transaction(&self, id: &str) -> Found<'a> {
        let [program] = self.transactions.get(&id.to_uppercase())?.as_slice() else {
            return None;
        };
        Some((program, Some(("framework", 0.85))))
    }

    /// The one place an ordinary edge changes: the reference's framework rule
    /// or its synthetic twin of the same declaration outranks the match.
    fn relabel(&self, edge: &Link, ids: &Ids) -> Option<Link> {
        let metadata = &edge.metadata;
        let confidence = metadata["confidence"].as_f64().filter(|c| *c < 0.9)?;
        let end = |id: &Value| ids.node(id.as_str()?);
        let source = end(&edge.source)?;
        let language = text(source, "language");
        let name = metadata["refName"].as_str().unwrap_or_default();
        let target = end(&edge.target)?;
        if !(self.labels).ruled(language, name, text(target, "kind"), confidence) {
            return None;
        }
        let kind = metadata["refKind"].as_str().or(edge.kind.as_str())?;
        let site = json!({"referenceName": name, "referenceKind": kind,
            "fromNodeId": edge.source, "line": edge.line, "column": edge.column});
        let path = text(source, "filePath");
        let same = |node: &Value| {
            node["id"] == target["id"]
                || twin(node) && ["filePath", "name"].iter().all(|k| node[*k] == target[*k])
        };
        let better = |rule: Option<&Verdict>| {
            rule.is_some_and(|rule| rule.confidence > confidence && same(rule.node))
        };
        let Some(Verdict {
            node,
            strategy: strategy @ "framework",
            confidence,
        }) = self.labels.verdict_if(path, language, &site, better)
        else {
            return None;
        };
        let hit = Hit {
            node,
            strategy,
            confidence,
        };
        hit.edge(self.files.get(path)?, &site)
    }
}

fn clean(site: &Value) -> Value {
    let mut site = site.clone();
    if let Some(map) = site.as_object_mut() {
        map.retain(|k, _| k != "framework" && k != "hint");
    }
    site
}

pub(super) fn apply<'a>(files: &'a Files, ids: &Ids<'a>, result: &mut Links<'a>) {
    // Every route or framework declaration leaves a hint in its own file.
    let needed = files.values().any(|f| f["server"].is_object())
        || files
            .keys()
            .any(|p| p.ends_with(".swift") || p.ends_with(".go"))
        || result.unresolved.values().flatten().any(|site| {
            site["referenceName"]
                .as_str()
                .is_some_and(|n| n.starts_with("cics-transid:"))
        });
    if !needed {
        return;
    }
    let ctx = Context::new(files);
    if ctx.labels.any() {
        let better = parallel::map(&result.edges, |edges| {
            let edges = edges.iter().enumerate();
            let better = edges.filter_map(|(i, edge)| Some((i, ctx.relabel(edge, ids)?)));
            better.collect::<Vec<_>>()
        });
        for (edges, better) in result.edges.iter_mut().zip(better) {
            for (i, edge) in better {
                Arc::make_mut(edges)[i] = edge;
            }
        }
    }
    let edge = |path: &str, site: &Value, (node, label): (&Value, Option<(&'static str, f64)>)| {
        let file = files.get(path)?;
        let language = nodes(file)
            .find(|n| n["id"] == site["fromNodeId"])
            .map_or("", |n| text(n, "language"));
        let (strategy, confidence) =
            label.unwrap_or_else(|| ctx.labels.label(path, language, site, node));
        let hit = Hit {
            node,
            strategy,
            confidence,
        };
        hit.edge(file, site)
    };
    let mut open: Vec<_> = std::mem::take(&mut result.unresolved).into_iter().collect();
    let found = parallel::map(&open, |(path, sites)| {
        let link = |site: &Cow<Value>| edge(path, site, ctx.leftover(path, site)?);
        let sites = sites.iter().enumerate();
        let found = sites.filter_map(|(i, site)| Some((i, link(site)?)));
        found.unzip::<_, _, BTreeSet<_>, Vec<_>>()
    });
    for ((_, sites), (linked, edges)) in open.iter_mut().zip(found) {
        if !linked.is_empty() {
            let mut i = 0..;
            sites.retain(|_| i.next().is_some_and(|i| !linked.contains(&i)));
            result.edges.push(edges.into());
        }
    }
    open.retain(|(_, sites)| !sites.is_empty());
    result.unresolved = open.into_iter().collect();
    let packages = go::Packages::new(files);
    let mut routes = Vec::new();
    for (path, file) in files {
        for site in file["server"]["sites"].as_array().into_iter().flatten() {
            let found = ctx.handler(&packages, path, site);
            match found.and_then(|found| edge(path, site, found)) {
                Some(edge) => routes.push(edge),
                None => result
                    .unresolved
                    .entry(path)
                    .or_default()
                    .push(Cow::Owned(clean(site))),
            }
        }
    }
    routes.extend(go::goframe(files).into_iter().map(Link::from));
    result.edges.push(routes.into());
}

#[cfg(test)]
mod tests;
