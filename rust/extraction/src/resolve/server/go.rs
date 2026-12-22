// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Go handlers by package and receiver type, and GoFrame request types.
use super::{callable, nodes, text, unique, Context, Files, Found};
use crate::server::re;
use crate::value::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Directories with Go files, and the module paths they are imported under.
/// go.mod is not part of the snapshot, so the prefix most imports share is it.
#[derive(Default)]
pub(super) struct Packages<'a> {
    /// The package clause of each directory.
    directories: BTreeMap<&'a str, Option<&'a str>>,
    modules: BTreeSet<&'a str>,
}

impl<'a> Packages<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let mut found = Self::default();
        let routed = |f: &Value| {
            let list = f["server"]["frameworks"].as_array();
            list.is_some_and(|l| l.iter().any(|n| n == "go"))
        };
        if !files.values().any(routed) {
            return found;
        }
        let go = || files.iter().filter(|(p, _)| p.ends_with(".go"));
        for (path, file) in go() {
            let package = file["go"]["package"].as_str();
            let known = found.directories.entry(directory(path)).or_default();
            if !path.ends_with("_test.go") {
                *known = known.or(package);
            }
        }
        let mut votes: BTreeMap<&str, usize> = BTreeMap::new();
        for import in go()
            .flat_map(|(_, f)| nodes(f))
            .filter(|n| n["kind"] == "import")
        {
            let path = text(import, "name");
            if let Some(module) = found.suffix(path).map(|(module, _)| module) {
                *votes.entry(module).or_default() += 1;
            }
        }
        let most = votes.values().max().copied().unwrap_or(0);
        let winners: Vec<_> = votes.iter().filter(|(_, n)| **n == most).collect();
        if let [(module, _)] = winners.as_slice() {
            found.modules.insert(module);
        }
        found
    }

    fn suffix<'p>(&self, import: &'p str) -> Option<(&'p str, &'p str)> {
        let first = import.split('/').next()?;
        if matches!(
            first,
            "archive"
                | "bufio"
                | "bytes"
                | "compress"
                | "container"
                | "context"
                | "crypto"
                | "database"
                | "embed"
                | "encoding"
                | "errors"
                | "expvar"
                | "flag"
                | "fmt"
                | "go"
                | "hash"
                | "html"
                | "image"
                | "index"
                | "io"
                | "log"
                | "maps"
                | "math"
                | "mime"
                | "net"
                | "os"
                | "path"
                | "plugin"
                | "reflect"
                | "regexp"
                | "runtime"
                | "slices"
                | "sort"
                | "strconv"
                | "strings"
                | "sync"
                | "syscall"
                | "testing"
                | "text"
                | "time"
                | "unicode"
                | "unsafe"
        ) {
            return None;
        }
        // The longest directory that ends the import path.
        import
            .match_indices('/')
            .map(|(i, _)| (&import[..i], &import[i + 1..]))
            .find(|(_, dir)| self.directories.contains_key(dir))
    }

    fn package<'p>(&self, import: &'p str) -> Option<&'p str> {
        if self.modules.contains(import) && self.directories.contains_key("") {
            return Some("");
        }
        let (module, dir) = self.suffix(import)?;
        (self.modules.contains(module) || dir.contains('/')).then_some(dir)
    }
}

impl<'a> Context<'a> {
    /// `Some(None)` is an import from outside the repository.
    fn go_import(&self, packages: &Packages, path: &str, name: &str) -> Option<Option<&'a str>> {
        nodes(self.files.get(path)?)
            .filter(|n| n["kind"] == "import")
            .find_map(|n| {
                let import = n["name"].as_str()?;
                let dir = packages.package(import);
                let alias = text(n, "signature")
                    .split('"')
                    .next()
                    .unwrap_or_default()
                    .trim();
                let declared = || packages.directories.get(dir?).copied().flatten();
                let last = import
                    .rsplit('/')
                    .find(|s| !re!(r"^v\d+$").is_match(s))
                    .unwrap_or(import);
                let local = if alias.is_empty() {
                    declared().unwrap_or(last)
                } else {
                    alias
                };
                (local == name).then_some(dir)
            })
    }

    fn go_declared(&self, dir: &str, qualified: &str, kind: &str) -> Option<&'a Value> {
        let name = qualified.rsplit("::").next()?;
        unique(self.named(name, "go").filter(|n| {
            let path = text(n, "filePath");
            n["kind"] == kind
                && n["qualifiedName"] == qualified
                && directory(path) == dir
                && !path.ends_with("_test.go")
        }))
    }

    /// The directory and bare name of `T` or `pkg.T`, as `path` writes it.
    fn go_name<'n>(
        &self,
        packages: &Packages,
        path: &'a str,
        name: &'n str,
    ) -> Option<(&'a str, &'n str)> {
        match name.split_once('.') {
            Some((package, name)) => Some((self.go_import(packages, path, package)??, name)),
            None => Some((directory(path), name)),
        }
    }

    pub(super) fn go(&self, packages: &Packages, path: &str, site: &Value) -> Found<'a> {
        let (path, file) = self.files.get_key_value(path)?;
        let hint = &site["hint"];
        let expr = hint["expr"].as_str()?;
        let line = site["line"].as_u64()?;
        let bound = |name: &str| {
            file["go"]["bound"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|b| {
                    b[0] == name
                        && b[1].as_u64().is_some_and(|start| start <= line)
                        && b[2].as_u64().is_some_and(|end| end >= line)
                })
        };
        let Some((root, member)) = expr.split_once('.') else {
            if bound(expr) {
                return None;
            }
            return Some((self.go_declared(directory(path), expr, "function")?, None));
        };
        let name = member.rsplit('.').next()?;
        if !member.contains('.') {
            let owner = &hint["owner"];
            let known = if let Some(kind) = owner["type"].as_str() {
                Some(self.go_name(packages, path, kind)?)
            } else if let Some(call) = owner["call"].as_str() {
                let (dir, function) = self.go_name(packages, path, call)?;
                let constructor = self.go_declared(dir, function, "function")?;
                let result =
                    re!(r"^\((?:[^()]|\([^()]*\))*\)\s*\(?\s*(?:\w+\s+)?\*?([A-Za-z_][\w.]*)")
                        .captures(text(constructor, "signature"))?
                        .get(1)?
                        .as_str();
                let (home, _) = self.files.get_key_value(text(constructor, "filePath"))?;
                Some(self.go_name(packages, home, result)?)
            } else if hint.get("owner").is_some() {
                // Assignments in the function disagree.
                return None;
            } else {
                None
            };
            if let Some((dir, kind)) = known {
                let method = self.go_declared(dir, &format!("{kind}::{name}"), "method")?;
                return Some((method, None));
            }
            if let Some(dir) = self
                .go_import(packages, path, root)
                .filter(|_| !bound(root))
            {
                return Some((self.go_declared(dir?, name, "function")?, None));
            }
        }
        // The receiver's type is out of sight. Only one method may fit.
        let mut fits = self
            .labels
            .pool(name)
            .iter()
            .copied()
            .filter(|n| callable(n) && n["language"] == "go")
            .filter(|n| !text(n, "filePath").ends_with("_test.go"));
        let only = fits.next().filter(|n| n["kind"] == "method")?;
        fits.next().is_none().then_some((only, None))
    }
}

/// The addon a path belongs to. Addons clone the core module tree.
fn addon(path: &str) -> &str {
    re!(r"(?:^|/)addons/([^/]+)/")
        .captures(path)
        .and_then(|c| c.get(1))
        .map_or("", |m| m.as_str())
}

/// GoFrame routes reach the method whose parameter is their request type.
pub(super) fn goframe(files: &Files) -> Vec<Value> {
    const MARKER: &str = "::goframe-route:";
    let mut routes = Vec::new();
    for file in files.values() {
        let list = file["server"]["frameworks"].as_array();
        if list.is_some_and(|l| l.iter().any(|n| n == "goframe")) {
            routes.extend(
                nodes(file)
                    .filter_map(|n| Some((n, text(n, "qualifiedName").split_once(MARKER)?.1))),
            );
        }
    }
    if routes.is_empty() {
        return Vec::new();
    }
    let mut handlers: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for method in files
        .iter()
        .filter(|(p, _)| p.ends_with(".go"))
        .flat_map(|(_, f)| nodes(f))
        .filter(|n| n["kind"] == "method")
    {
        let mut types = BTreeSet::new();
        for c in re!(r"\*\s*((?:\w+\.)?([A-Z]\w*))\b").captures_iter(text(method, "signature")) {
            types.extend([c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()]);
        }
        for name in types {
            handlers.entry(name).or_default().push(method);
        }
    }
    let mut edges = Vec::new();
    for (route, request) in routes {
        let bare = request.rsplit('.').next().unwrap_or(request);
        let Some(fits) = handlers.get(request).or_else(|| handlers.get(bare)) else {
            continue;
        };
        let near: Vec<_> = fits
            .iter()
            .copied()
            .filter(|h| re!(r"/controllers?/").is_match(text(h, "filePath")))
            .collect();
        let near = if near.is_empty() { fits } else { &near };
        let module = addon(text(route, "filePath"));
        let handler = match near.as_slice() {
            [only] => Some(*only),
            many => unique(
                many.iter()
                    .copied()
                    .filter(|h| addon(text(h, "filePath")) == module),
            ),
        };
        if let Some(handler) = handler {
            let at = format!("{}:{}", text(handler, "filePath"), handler["startLine"]);
            edges.push(json!({
                "source": route["id"], "target": handler["id"], "kind": "calls",
                "line": route["startLine"], "provenance": "heuristic",
                "metadata": {"synthesizedBy": "goframe-route", "route": route["name"],
                    "requestType": bare, "registeredAt": at},
            }));
        }
    }
    edges
}
