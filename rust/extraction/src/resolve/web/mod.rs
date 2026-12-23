// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Links that need a framework to be read: route handlers, imports of component
//! files and calls into native modules. The reference looks most of these up by
//! name alone. Here the declaring file must be proven by an import, a lexical
//! declaration or a registered module name, and the name only rates the link.

use super::{forward, modules::Modules, nodes, ranking, unique, Hit, Link, Names};
use crate::parallel;
use crate::value::Value;
use crate::web::text::{statement, Import};
use std::collections::BTreeMap;

fn component_file(language: &str) -> bool {
    matches!(language, "vue" | "svelte" | "astro")
}

fn script(language: &str) -> bool {
    matches!(language, "typescript" | "tsx" | "javascript" | "jsx")
}

/// Nodes made from a framework pattern. Ordinary name lookup must not find
/// them: a Java type `Chart` is not the view component `Chart`.
pub(super) fn synthetic(node: &Value) -> bool {
    let id = node["id"].as_str().unwrap_or_default();
    [
        "route:",
        "middleware:",
        "rn-export:",
        "expo-module:",
        "fabric-",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
}

fn language(file: &Value) -> Option<&str> {
    nodes(file).find(|n| n["kind"] == "file" || n["kind"] == "component")?["language"].as_str()
}

/// Middleware names that the reference links with a fixed confidence.
fn middleware(name: &str) -> bool {
    let name = name.to_lowercase();
    matches!(
        name.as_str(),
        "auth"
            | "authenticate"
            | "authorization"
            | "cors"
            | "helmet"
            | "logger"
            | "errorhandler"
            | "notfound"
    ) || ["validate", "sanitize", "ratelimit"]
        .iter()
        .any(|p| name.starts_with(p))
        || name.ends_with("middleware")
}

pub(super) struct Index<'s, 'a> {
    files: &'s Modules<'a>,
    names: &'s Names<'a>,
    indexes: &'s BTreeMap<&'a str, Names<'a>>,
    /// Import bindings of the files whose sites are resolved here.
    imports: BTreeMap<&'a str, BTreeMap<String, Import>>,
    /// Files that implement a native module, by its JavaScript name.
    native: BTreeMap<&'a str, Vec<(&'a str, &'a Value)>>,
}

impl<'s, 'a> Index<'s, 'a> {
    pub fn new(
        files: &'s Modules<'a>,
        names: &'s Names<'a>,
        indexes: &'s BTreeMap<&'a str, Names<'a>>,
    ) -> Self {
        let mut native: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (path, file) in files.all() {
            let exports = &file["nativeExports"];
            if let Some(module) = exports["module"].as_str() {
                native.entry(module).or_default().push((path, file));
            }
        }
        let all: Vec<_> = files.all().iter().collect();
        let imports = parallel::map(&all, |(path, file)| {
            let statements = || nodes(file).filter(|n| n["kind"] == "import");
            let used = match language(file) {
                Some(l) if component_file(l) => true,
                Some(l) if script(l) => {
                    !native.is_empty()
                        || file["nestModules"].is_object()
                        || statements()
                            .any(|n| n["name"].as_str().is_some_and(|s| s.starts_with("$lib/")))
                }
                _ => false,
            };
            used.then(|| {
                let mut bindings = BTreeMap::new();
                for signature in statements().filter_map(|n| n["signature"].as_str()) {
                    statement(signature, &mut bindings);
                }
                (*path, bindings)
            })
        });
        Self {
            files,
            names,
            indexes,
            imports: imports.into_iter().flatten().collect(),
            native,
        }
    }

    /// Confidence of an exact-name match that ends at `target`.
    fn rate(&self, path: &str, language: &str, name: &str, target: &Value) -> f64 {
        let count: usize = self
            .indexes
            .values()
            .chain([self.names])
            .filter_map(|names| names.get(name))
            .map(Vec::len)
            .sum();
        if count <= 1 {
            return if target["language"] == language {
                0.9
            } else {
                0.5
            };
        }
        let other = target["filePath"].as_str().unwrap_or_default();
        if ranking::proximity(path, other) >= 30 {
            0.7
        } else {
            0.4
        }
    }

    fn named(&self, path: &str, language: &str, name: &str, node: &'a Value) -> Hit<'a> {
        Hit {
            node,
            strategy: "exact-match",
            confidence: self.rate(path, language, name, node),
        }
    }

    fn module(&self, path: &str, spec: &str, language: &str) -> Option<&'a Value> {
        let sfc = component_file(language);
        let relative = spec.starts_with("./") || spec.starts_with("../");
        if relative && !sfc {
            return self.files.find(path, spec, language);
        }
        let mut bases = Vec::new();
        if relative {
            let mut parts: Vec<_> = path.split('/').collect();
            parts.pop();
            for part in spec.split('/') {
                match part {
                    "." => {}
                    ".." => {
                        parts.pop()?;
                    }
                    "" => return None,
                    _ => parts.push(part),
                }
            }
            bases.push(parts.join("/"));
        } else {
            // `$lib` is the src/lib of the package that holds the file.
            let own = match path.find("/src/") {
                _ if path.starts_with("src/") => "",
                Some(i) => &path[..=i],
                None => "",
            };
            if let Some(rest) = spec.strip_prefix("$lib/") {
                bases.push(format!("{own}src/lib/{rest}"));
            } else {
                let rest = spec
                    .strip_prefix("~/")
                    .or(spec.strip_prefix("@/"))
                    .filter(|_| sfc)?;
                bases.push(format!("{own}src/{rest}"));
                bases.push(format!("src/{rest}"));
            }
        }
        let own = format!(".{language}");
        let index = format!("/index.{language}");
        let mut suffixes = vec![".ts", ".js", ".tsx", ".jsx", "/index.ts", "/index.js", ""];
        if sfc {
            suffixes.insert(2, &own);
            suffixes.insert(7, &index);
        }
        bases.iter().find_map(|base| {
            suffixes
                .iter()
                .find_map(|s| self.files.get(&format!("{base}{s}")))
        })
    }

    /// The declaration behind an import, or behind a member of it.
    fn target(
        &self,
        path: &str,
        language: &str,
        import: &Import,
        member: Option<&str>,
    ) -> Option<&'a Value> {
        let file = self.module(path, &import.module, language)?;
        let own =
            |name: &str| {
                unique(nodes(file).filter(|n| {
                    n["qualifiedName"] == name && n["kind"] != "import" && !synthetic(n)
                }))
            };
        let lookup = |name: &str| {
            // `forward::lookup` borrows the name for as long as the snapshot.
            let known = nodes(file)
                .find_map(|n| n["name"].as_str().filter(|n| *n == name))
                .or_else(|| {
                    let links = file["forwarded"].as_array()?;
                    links
                        .iter()
                        .find_map(|e| e["alias"].as_str().filter(|n| *n == name))
                })
                .or_else(|| self.names.get_key_value(name).map(|(k, _)| k))?;
            let dialect = if script(language) {
                language
            } else {
                "typescript"
            };
            Some(forward::lookup(self.files, file, known, dialect)?.1)
        };
        let found = |name: &str| lookup(name).or_else(|| own(name).filter(|_| import.common));
        let symbol = match import.name.as_str() {
            "*" if member.is_some() => {
                return found(member?).or_else(|| self.member(file, None, member?))
            }
            "*" | "default" => match self::language(file) {
                Some(l) if component_file(l) => nodes(file).find(|n| n["kind"] == "component"),
                _ => file["defaultExport"].as_str().and_then(own),
            },
            name => found(name),
        };
        match member {
            None => symbol,
            Some(member) => self.member(file, Some(symbol?), member),
        }
    }

    /// A method of an exported object or of the instance it holds. The value
    /// itself has no type, so the module may declare only one such method.
    fn member(&self, file: &'a Value, owner: Option<&Value>, member: &str) -> Option<&'a Value> {
        let node = unique(nodes(file).filter(|n| {
            n["name"] == member
                && matches!(n["kind"].as_str(), Some("function" | "method"))
                && !synthetic(n)
        }))?;
        let Some(owner) = owner else {
            return Some(node);
        };
        let line = node["startLine"].as_u64()?;
        let inside = owner["startLine"].as_u64()? <= line && line <= owner["endLine"].as_u64()?;
        (inside || node["kind"] == "method").then_some(node)
    }

    fn local(&self, file: &'a Value, name: &str) -> Option<&'a Value> {
        unique(
            nodes(file)
                .filter(|n| n["qualifiedName"] == name && n["kind"] != "import" && !synthetic(n)),
        )
    }

    pub fn resolve(
        &self,
        edges: &[Link],
        path: &str,
        language: Option<&str>,
        file: &'a Value,
        site: &Value,
        hit: Option<Hit<'a>>,
    ) -> Option<Hit<'a>> {
        if site["web"].is_object() {
            return self.route(edges, path, file, site);
        }
        if hit.is_some() {
            return hit;
        }
        // A component without a script has no file node.
        let language = language.or(site["language"].as_str())?;
        if component_file(language) {
            return self.component(path, language, file, site);
        }
        if !script(language) {
            return None;
        }
        self.library(path, language, site)
            .or_else(|| self.bridge(path, language, file, site))
    }

    /// The handler or component of a route.
    fn route(&self, edges: &[Link], path: &str, file: &'a Value, site: &Value) -> Option<Hit<'a>> {
        let web = &site["web"];
        let name = site["referenceName"].as_str()?;
        let language = site["language"].as_str()?;
        if web["below"] == true {
            let line = site["line"].as_u64()?;
            let node = nodes(file)
                .filter(|n| {
                    n["kind"] == "method"
                        && n["name"] == name
                        && n["startLine"].as_u64() >= Some(line)
                })
                .min_by_key(|n| n["startLine"].as_u64())?;
            return Some(self.named(path, language, name, node));
        }
        let mut hit = None;
        if let Some(module) = web["module"].as_str() {
            let import = Import {
                module: module.into(),
                name: web["export"].as_str()?.into(),
                common: web["common"] == true,
            };
            let member = web["member"].as_str();
            hit = self.target(path, language, &import, member).map(|node| {
                let exported = node["isExported"] == true || import.name == "default";
                if member.is_none() && exported {
                    Hit::imported(node)
                } else {
                    self.named(path, language, name, node)
                }
            });
        } else if web["local"] == true {
            hit = self
                .local(file, name)
                .map(|node| self.named(path, language, name, node));
        }
        if hit.is_none() {
            // The grammar saw the same call. Its target is as good for the route.
            if let (Some(start), Some(end)) = (web["span"][0].as_u64(), web["span"][1].as_u64()) {
                let node = |id: &Value| nodes(file).any(|n| n["id"] == *id);
                let mut targets: Vec<_> = edges
                    .iter()
                    .rev()
                    .take_while(|e| node(&e["source"]))
                    .filter(|e| {
                        e["kind"] == "calls"
                            && e["line"].as_u64().is_some_and(|l| start <= l && l <= end)
                    })
                    .filter(|e| {
                        let called = e["metadata"]["refName"].as_str().unwrap_or_default();
                        called.rsplit('.').next() == Some(name)
                    })
                    .map(|e| &e["target"])
                    .collect();
                targets.sort_by_key(|t| t.as_str());
                targets.dedup();
                let target = unique(targets.into_iter())?;
                let pool = self.names.get(name)?;
                let node = pool.iter().copied().find(|n| n["id"] == *target)?;
                hit = Some(self.named(path, language, name, node));
            }
        }
        let mut hit = hit?;
        let component = matches!(language, "tsx" | "jsx")
            && matches!(
                hit.node["kind"].as_str(),
                Some("component" | "function" | "class")
            );
        if hit.confidence < 0.8 && (component || middleware(name)) {
            hit.strategy = "framework";
            hit.confidence = 0.8;
        }
        Some(hit)
    }

    /// Imports, calls and template tags of a component file.
    fn component(
        &self,
        path: &str,
        language: &str,
        file: &'a Value,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        let kind = site["referenceKind"].as_str()?;
        if kind == "imports" && name.contains('/') {
            let module = self.module(path, name, language)?;
            if name.starts_with('.') {
                let matched = self
                    .indexes
                    .get(language)
                    .and_then(|names| super::file_path_hit(names, path, name))
                    .filter(|h| nodes(module).any(|n| n["id"] == h.node["id"]));
                return matched.or_else(|| {
                    nodes(file)
                        .find(|n| n["kind"] == "import" && n["name"] == name)
                        .map(Hit::qualified)
                });
            }
            return self.aliased(module);
        }
        if site["parameterCall"] == true
            || !matches!(kind, "imports" | "calls" | "references" | "instantiates")
        {
            return None;
        }
        // A declaration or parameter of this file hides the import.
        if nodes(file).any(|n| {
            n["name"] == name && n["kind"] != "import" && n["kind"] != "component" && !synthetic(n)
                || n["id"] == site["fromNodeId"]
                    && n["signature"].as_str().is_some_and(|s| {
                        s.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|word| word == name)
                    })
        }) {
            return None;
        }
        if let Some(import) = self.imports.get(path)?.get(name) {
            let node = self.target(path, language, import, None)?;
            return Some(if import.module.starts_with("$lib/") {
                self.named(path, language, name, node)
            } else {
                Hit::imported(node)
            });
        }
        // Nuxt registers everything below components/ by file name.
        if kind != "references" || language != "vue" {
            return None;
        }
        let pool = self.indexes.get("vue")?.get(name)?;
        let node = unique(pool.iter().copied().filter(|n| n["kind"] == "component"))?;
        let registered = format!("/{}", node["filePath"].as_str()?).contains("/components/");
        registered.then(|| self.named(path, language, name, node))
    }

    fn aliased(&self, module: &'a Value) -> Option<Hit<'a>> {
        Some(Hit {
            node: nodes(module).next()?,
            strategy: "framework",
            confidence: 0.9,
        })
    }

    /// `$lib` imports of a SvelteKit script.
    fn library(&self, path: &str, language: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        if site["referenceKind"] == "imports" && name.starts_with("$lib/") {
            return self.aliased(self.module(path, name, language)?);
        }
        let import = self.imports.get(path)?.get(name)?;
        if !import.module.starts_with("$lib/")
            || site["parameterCall"] == true
            || nodes(self.files.get(path)?).any(|n| n["name"] == name && n["kind"] != "import")
        {
            return None;
        }
        let node = self.target(path, language, import, None)?;
        Some(self.named(path, language, name, node))
    }

    /// A call from JavaScript into a React Native or Expo module.
    fn bridge(&self, path: &str, language: &str, file: &'a Value, site: &Value) -> Option<Hit<'a>> {
        if self.native.is_empty() || site["referenceKind"] != "calls" {
            return None;
        }
        let name = site["referenceName"].as_str()?;
        let direct = file["nativeCalls"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| c[0] == site["line"] && c[1] == site["column"]);
        let (module, method) = if let Some(call) = direct {
            (call[2].as_str()?, call[3].as_str()?)
        } else {
            let (owner, method) = name.split_once('.')?;
            let module = match file["nativeModules"][owner].as_str() {
                Some(module) => module,
                None => {
                    let import = self
                        .imports
                        .get(path)?
                        .get(owner)
                        .filter(|i| i.name == "default")?;
                    self.files.find(path, &import.module, language)?["nativeDefault"].as_str()?
                }
            };
            (module, method)
        };
        let targets: Vec<_> = self
            .native
            .get(module)?
            .iter()
            .filter_map(|(path, file)| {
                let exports = &file["nativeExports"];
                // Only a TurboModule spec turns ordinary methods into exports.
                let id = exports["methods"][method].as_str().or_else(|| {
                    self.specified(module, method)
                        .then(|| exports["plain"][method].as_str())?
                })?;
                Some((*path, nodes(file).find(|n| n["id"] == id)?))
            })
            .collect();
        // Every platform has its own implementation. One edge stands for the
        // call, to Objective-C first and then in path order, as the reference.
        let (_, node) = *targets
            .iter()
            .min_by_key(|(path, n)| (n["language"] != "objc", *path))?;
        if targets
            .iter()
            .filter(|(_, n)| n["language"] == node["language"])
            .count()
            > 1
        {
            return None;
        }
        let qualified = node["qualifiedName"].as_str()?.ends_with(name) && name.contains('.');
        Some(Hit {
            node,
            strategy: if qualified {
                "qualified-name"
            } else {
                "framework"
            },
            confidence: if qualified { 0.85 } else { 0.6 },
        })
    }

    fn specified(&self, module: &str, method: &str) -> bool {
        self.files.values().any(|f| {
            f["nativeDefault"] == module
                && f["nativeSpec"]
                    .as_array()
                    .is_some_and(|spec| spec.iter().any(|m| m == method))
        })
    }

    /// New names of routes whose module `RouterModule` mounts below a prefix.
    pub fn renames(&self) -> BTreeMap<String, String> {
        let class = |path: &str, file: &'a Value, name: &str| {
            let found = match self.imports.get(path).and_then(|i| i.get(name)) {
                Some(import) => self.target(path, language(file)?, import, None),
                None => self.local(file, name),
            };
            found.filter(|n| n["kind"] == "class")
        };
        let mut prefixes = BTreeMap::new();
        let modules = || {
            self.files
                .all()
                .iter()
                .filter(|(_, f)| f["nestModules"].is_object())
        };
        for (path, file) in modules() {
            for entry in file["nestModules"]["prefixes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                let module = entry[0].as_str().and_then(|name| class(path, file, name));
                if let (Some(module), Some(prefix)) = (module, entry[1].as_str()) {
                    prefixes.insert(module["id"].as_str(), prefix.trim_matches('/'));
                }
            }
        }
        let mut names = BTreeMap::new();
        if prefixes.is_empty() {
            return names;
        }
        for (path, file) in modules() {
            for (controller, module) in file["nestModules"]["controllers"]
                .as_object()
                .into_iter()
                .flatten()
            {
                let prefix = module
                    .as_str()
                    .and_then(|name| class(path, file, name))
                    .and_then(|m| prefixes.get(&m["id"].as_str()))
                    .filter(|p| !p.is_empty());
                let (Some(prefix), Some(class)) = (prefix, class(path, file, controller)) else {
                    continue;
                };
                let owner = class["filePath"].as_str().and_then(|p| self.files.get(p));
                for route in owner
                    .into_iter()
                    .flat_map(nodes)
                    .filter(|n| n["kind"] == "route")
                {
                    let line = route["startLine"].as_u64();
                    let inside =
                        class["startLine"].as_u64() <= line && line <= class["endLine"].as_u64();
                    let parts = route["name"].as_str().and_then(|n| n.split_once(" /"));
                    if let (true, Some(id), Some((verb, rest))) =
                        (inside, route["id"].as_str(), parts)
                    {
                        let slash = if rest.is_empty() { "" } else { "/" };
                        names.insert(id.into(), format!("{verb} /{prefix}{slash}{rest}"));
                    }
                }
            }
        }
        names
    }
}

#[cfg(test)]
mod tests;
