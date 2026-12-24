// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Port of SpannerCG's `src/resolution/frameworks/terraform.ts`: Terraform references are
//! directory-scoped, so this is the whole rulebook. A miss must not fall back
//! to import or name matching.
use super::{Files, Hit};
use crate::value::{json, Map, Value};
use std::collections::BTreeMap;

const KEY: &str = "terraform";

/// Build transient module hints after the extraction cache write.
/// `{"source"?, "remoteState"?, "component"?, "componentVar"?}` for modules and
/// `{"default"}` for variables. Non-local sources are never kept (they can embed
/// credentials), and component names are kept only when they look like a path.
pub fn annotate_terraform(file: &mut Value, source: &str) {
    let lines: Vec<&str> = source.split('\n').collect();
    let mut hints = Map::new();
    for node in file["nodes"].as_array().into_iter().flatten() {
        let (Some(id), Some(qualified)) = (node["id"].as_str(), node["qualifiedName"].as_str())
        else {
            continue;
        };
        let start = node["startLine"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
        let end = (node["endLine"].as_u64().unwrap_or(0) as usize).min(lines.len());
        let span = lines.get(start..end).unwrap_or_default();
        let literal = |name| span.iter().find_map(|line| literal_attr(line, name));
        let mut hint = Map::new();
        if node["kind"] == "module" {
            if let Some(path) = literal("source") {
                if local(path) {
                    hint.insert("source".into(), path.into());
                }
                if remote_state(path) {
                    hint.insert("remoteState".into(), true.into());
                    if let Some(component) = literal("component") {
                        if component_name(component) {
                            hint.insert("component".into(), component.into());
                        }
                    } else if let Some(var) = span.iter().find_map(|line| component_var(line)) {
                        hint.insert("componentVar".into(), var.into());
                    }
                }
            }
        } else if qualified.starts_with("var.") {
            if let Some(default) = literal("default").filter(|v| component_name(v)) {
                hint.insert("default".into(), default.into());
            }
        }
        if !hint.is_empty() {
            hints.insert(id.into(), hint.into());
        }
    }
    if let Some(object) = file.as_object_mut() {
        if hints.is_empty() {
            object.remove(KEY);
        } else {
            object.insert(KEY.into(), json!(hints));
        }
    }
}

fn value_of<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    Some(
        line.trim_start()
            .strip_prefix(name)?
            .trim_start()
            .strip_prefix('=')?
            .trim_start(),
    )
}

fn literal_attr<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let (value, _) = value_of(line, name)?.strip_prefix('"')?.split_once('"')?;
    (!value.is_empty()).then_some(value)
}

fn component_var(line: &str) -> Option<&str> {
    let name = value_of(line, "component")?
        .strip_prefix("var.")?
        .trim_end();
    (!name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some(name)
}

fn component_name(value: &str) -> bool {
    value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./".contains(&b))
}

fn local(source: &str) -> bool {
    source.starts_with("./") || source.starts_with("../")
}

fn remote_state(source: &str) -> bool {
    source.ends_with("/remote-state") || source.contains("/remote-state/")
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(dir, _)| dir)
}

fn parent_of(dir: &str) -> Option<&str> {
    (dir != ".").then(|| dir_of(dir))
}

/// Join and normalize. Leading `..` is kept so a source escaping the repository
/// never matches a project directory.
fn join(base: &str, relative: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in base.split('/').chain(relative.split('/')) {
        match part {
            "" | "." => (),
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

#[derive(Clone, Copy)]
struct Decl<'a> {
    dir: &'a str,
    node: &'a Value,
    hint: Option<&'a Value>,
}

pub(super) struct Index<'a> {
    /// Declarations in path order, then extraction order.
    names: BTreeMap<&'a str, Vec<Decl<'a>>>,
    /// Entry file node per directory: `main.tf`, else the first `.tf`/`.tofu`.
    /// `None` when the chosen file has no file node.
    entries: BTreeMap<&'a str, (bool, Option<&'a Value>)>,
}

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let mut names: BTreeMap<&str, Vec<Decl>> = BTreeMap::new();
        let mut entries: BTreeMap<&str, (bool, Option<&Value>)> = BTreeMap::new();
        for (path, file) in files {
            if !path.ends_with(".tf") && !path.ends_with(".tfvars") && !path.ends_with(".tofu") {
                continue;
            }
            let dir = dir_of(path);
            let nodes = || file["nodes"].as_array().into_iter().flatten();
            for node in nodes() {
                if let Some(name) = node["qualifiedName"].as_str() {
                    let hint = node["id"].as_str().and_then(|id| file[KEY].get(id));
                    names
                        .entry(name)
                        .or_default()
                        .push(Decl { dir, node, hint });
                }
            }
            if path.ends_with(".tf") || path.ends_with(".tofu") {
                let main = path.rsplit('/').next() == Some("main.tf");
                let entry = || (main, nodes().find(|n| n["kind"] == "file"));
                let slot = entries.entry(dir).or_insert_with(entry);
                if main && !slot.0 {
                    *slot = entry();
                }
            }
        }
        Self { names, entries }
    }

    fn named(&self, name: &str) -> &[Decl<'a>] {
        self.names.get(name).map_or(&[], Vec::as_slice)
    }

    fn in_dir(&self, name: &str, dir: &str) -> Option<Decl<'a>> {
        self.named(name).iter().find(|d| d.dir == dir).copied()
    }

    /// Returns a hit only for Terraform scoping rules. `path` is the
    /// reference site's repository-relative file.
    pub(super) fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        let dir = dir_of(path);
        if let Some((module, child)) = name
            .strip_prefix("module.")
            .and_then(|rest| rest.split_once(':'))
        {
            if !module.is_empty()
                && !child.is_empty()
                && !module.contains(|c: char| c == '.' || c.is_whitespace())
            {
                return self.wired(module, child, dir);
            }
        }
        if let Some(decl) = self.in_dir(name, dir) {
            return hit(decl.node, 0.95);
        }
        let provider = name.starts_with("provider.");
        if !provider && !(path.ends_with(".tfvars") && name.starts_with("var.")) {
            return None;
        }
        let mut up = parent_of(dir);
        while let Some(ancestor) = up {
            let found = self
                .named(name)
                .iter()
                .find(|d| d.dir == ancestor && (!provider || d.node["kind"] == "namespace"));
            if let Some(decl) = found {
                return hit(decl.node, 0.9);
            }
            up = parent_of(ancestor);
        }
        None
    }

    fn wired(&self, module: &str, child: &str, dir: &str) -> Option<Hit<'a>> {
        // A unique name in another module does not make it visible here.
        let decl = super::unique(
            self.named(&format!("module.{module}"))
                .iter()
                .filter(|d| d.dir == dir && d.node["kind"] == "module"),
        )?;
        let hint = decl.hint?;

        if let Some(output) = child.strip_prefix("remote-output.") {
            if hint["remoteState"] != true {
                return None;
            }
            let component = hint["component"].as_str().or_else(|| {
                let var = format!("var.{}", hint["componentVar"].as_str()?);
                super::unique(self.named(&var).iter().filter(|d| d.dir == decl.dir))?.hint?
                    ["default"]
                    .as_str()
            })?;
            let suffix = format!("/{component}");
            let mut outputs = self
                .named(&format!("output.{output}"))
                .iter()
                .filter(|d| d.dir == component || d.dir.ends_with(&suffix));
            let first = outputs.next()?;
            // Two directories claiming the component name is never guessed.
            return outputs
                .all(|d| d.dir == first.dir)
                .then(|| hit(first.node, 0.9))?;
        }

        let target = join(decl.dir, hint["source"].as_str()?);
        if child == "file" {
            return hit(self.entries.get(target.as_str())?.1?, 0.95);
        }
        hit(self.in_dir(child, &target)?.node, 0.95)
    }
}

fn hit(node: &Value, confidence: f64) -> Option<Hit<'_>> {
    Some(Hit {
        node,
        strategy: "framework",
        confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, decls: &[(&str, &str)], source: &str) -> (String, Value) {
        let mut nodes = vec![json!({"id":format!("file:{path}"),"kind":"file"})];
        let end = source.split('\n').count();
        nodes.extend(decls.iter().map(|(kind, name)| {
            json!({"id":format!("{path}:{name}"),"kind":kind,"qualifiedName":name,
                "startLine":1,"endLine":end})
        }));
        let mut file = json!({ "nodes": nodes });
        annotate_terraform(&mut file, source);
        (path.into(), file)
    }

    fn target(files: &Files, path: &str, name: &str) -> Option<String> {
        let site = json!({ "referenceName": name });
        let found = Index::new(files).resolve(path, &site)?;
        found.node["id"].as_str().map(str::to_owned)
    }

    #[test]
    fn directory_scope_and_ancestors() {
        let files: Files = [
            file("main.tf", &[("variable", "var.region")], ""),
            file("modules/a/v.tf", &[("variable", "var.cidr")], ""),
            file("p.tf", &[("namespace", "provider.aws.east")], ""),
        ]
        .into_iter()
        .collect();
        assert_eq!(target(&files, "modules/b/x.tf", "var.cidr"), None);
        assert_eq!(target(&files, "modules/a/x.tf", "var.region"), None);
        assert_eq!(
            target(&files, "envs/prod.tfvars", "var.region").as_deref(),
            Some("main.tf:var.region")
        );
        assert_eq!(target(&files, "envs/prod.tfvars", "var.cidr"), None);
        assert_eq!(
            target(&files, "modules/a/x.tf", "provider.aws.east").as_deref(),
            Some("p.tf:provider.aws.east")
        );
    }

    #[test]
    fn local_module_wiring() {
        let files: Files = [
            file(
                "env/main.tf",
                &[("module", "module.net")],
                "module \"net\" {\r\n  source = \"../modules/net\" # local\r\n}",
            ),
            file("modules/net/a.tf", &[("variable", "var.cidr")], ""),
            file("modules/net/main.tf", &[], ""),
            file("modules/other/v.tf", &[("variable", "var.name")], ""),
        ]
        .into_iter()
        .collect();
        let get = |name| target(&files, "env/main.tf", name);
        assert_eq!(
            get("module.net:file").as_deref(),
            Some("file:modules/net/main.tf")
        );
        assert_eq!(
            get("module.net:var.cidr").as_deref(),
            Some("modules/net/a.tf:var.cidr")
        );
        assert_eq!(get("module.net:var.name"), None);
        assert_eq!(target(&files, "sibling/main.tf", "module.net:file"), None);
    }

    #[test]
    fn registry_source_is_neither_stored_nor_followed() {
        let (path, main) = file(
            "main.tf",
            &[("module", "module.x")],
            "source = \"git::https://token@example.com/x\"",
        );
        assert!(main.get(KEY).is_none());
        let files: Files = [(path, main)].into_iter().collect();
        assert_eq!(target(&files, "main.tf", "module.x:file"), None);
    }

    #[test]
    fn remote_state_requires_one_component_directory() {
        let mut files: Files = [
            file(
                "app/main.tf",
                &[("module", "module.vpc")],
                "source = \"org/yaml//modules/remote-state\"\ncomponent = var.name",
            ),
            file("app/v.tf", &[("variable", "var.name")], "default = \"vpc\""),
            file("c/vpc/o.tf", &[("variable", "output.id")], ""),
        ]
        .into_iter()
        .collect();
        let name = "module.vpc:remote-output.id";
        assert_eq!(
            target(&files, "app/main.tf", name).as_deref(),
            Some("c/vpc/o.tf:output.id")
        );
        files.extend([file("d/vpc/o.tf", &[("variable", "output.id")], "")]);
        assert_eq!(target(&files, "app/main.tf", name), None);
    }
}
