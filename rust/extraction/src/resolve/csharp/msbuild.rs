// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `<Using Include="A.B" />` in MSBuild files: `using` directives for a whole project.
//!
//! `file["msbuild"]` keeps the elements that decide about them in source order, each with
//! the conditions around it. A project reads `Directory.Build.props`, its own file and
//! `Directory.Build.targets`, with what they import. A condition with an unknown property
//! or function is neither true nor false, and what it guards is left out.

use crate::parallel;
use crate::resolve::Files;
use crate::value::{json, Value};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("static"));
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<(/?)([\w.:-]+)((?:\s+[\w.:-]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(/?)>"#)
        .expect("static")
});
static ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([\w.:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("static"));
static TOKEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"'[^']*'|\$\([\w.]+\)|==|!=|[!()]|[\w.]+|\S").expect("static"));
static PROPERTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\(([\w.]+)\)").expect("static"));

const MAX_IMPORTS: usize = 40;

pub(in crate::resolve) fn is_project(path: &str) -> bool {
    [".csproj", ".vbproj", ".props", ".targets"]
        .iter()
        .any(|e| path.ends_with(e))
}

fn attribute<'t>(attributes: &'t str, name: &str) -> Option<&'t str> {
    let mut all = ATTRIBUTE.captures_iter(attributes);
    let found = all.find(|a| a[1].eq_ignore_ascii_case(name))?;
    found.get(2).or(found.get(3)).map(|m| m.as_str())
}

pub(crate) fn annotate(file: &mut Value, path: &str, source: &str) {
    if !is_project(path) {
        return;
    }
    let source = COMMENT.replace_all(source, "");
    let mut found = Vec::new();
    // Open elements with their conditions.
    let mut open: Vec<(&str, Option<&str>)> = Vec::new();
    for tag in TAG.captures_iter(&source) {
        let name = tag.get(2).map_or("", |m| m.as_str());
        if !tag[1].is_empty() {
            while open.pop().is_some_and(|o| o.0 != name) {}
            continue;
        }
        let attributes = tag.get(3).map_or("", |m| m.as_str());
        let closed = !tag[4].is_empty();
        let condition = attribute(attributes, "Condition");
        // The branches of `Choose` depend on each other.
        let skipped = open.iter().any(|o| matches!(o.0, "Target" | "Choose"));
        let parent = open.last().map_or("", |o| o.0);
        let around = open.iter().filter_map(|o| o.1);
        let conditions: Vec<_> = around.chain(condition).collect();
        let text = |name| attribute(attributes, name);
        match (parent, name) {
            _ if skipped => {}
            ("Project" | "ImportGroup", "Import") if text("Sdk").is_none() => {
                found.push(json!(["import", text("Project"), conditions]));
            }
            ("PropertyGroup", _) => {
                let end = tag.get(0).map_or(0, |m| m.end());
                let value = match closed {
                    true => "",
                    false => source[end..].split('<').next().unwrap_or_default(),
                };
                found.push(json!(["set", name, value.trim(), conditions]));
            }
            ("ItemGroup", "Using") if closed => {
                let fixed = text("Static").is_some_and(|s| s.eq_ignore_ascii_case("true"));
                let row = json!([
                    "using",
                    text("Include"),
                    text("Remove"),
                    fixed,
                    text("Alias"),
                    conditions
                ]);
                found.push(row);
            }
            // A namespace that a VB.NET project imports.
            ("ItemGroup", "Import") => {
                found.push(json!(["open", text("Include"), conditions]));
            }
            _ => {}
        }
        if !closed {
            open.push((name, condition));
        }
    }
    if !found.is_empty() {
        file["msbuild"] = found.into();
    }
}

/// A directive that holds for all files of a project.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Directive<'a> {
    pub path: String,
    pub is_static: bool,
    pub alias: Option<&'a str>,
}

struct Project<'n, 'a> {
    files: &'a Files,
    /// Properties that some file of the repository sets. Others come from the SDK.
    names: &'n BTreeSet<String>,
    /// Values by lower-case name. `None` is unknown.
    values: HashMap<String, Option<String>>,
    /// Files in the order of reading.
    order: Vec<&'a str>,
    /// `Using` elements with their file, and `Import` elements of VB.NET.
    using: Vec<(&'a str, &'a Value)>,
    open: Vec<(&'a str, &'a Value)>,
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}

/// A path relative to the repository, without `.` and `..`.
fn normal(base: &str, path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let mut parts: Vec<_> = base.split('/').filter(|p| !p.is_empty()).collect();
    if path.starts_with('/') {
        parts.clear(); // From `MSBuildThisFileDirectory`.
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

impl<'a> Project<'_, 'a> {
    fn expand(&self, at: &str, text: &str) -> Option<String> {
        let mut known = true;
        let plain = PROPERTY.replace_all(text, |m: &regex::Captures<'_>| {
            let name = m[1].to_ascii_lowercase();
            let value = match name.as_str() {
                "msbuildthisfiledirectory" => Some(match folder(at) {
                    "" => "/".to_owned(),
                    own => format!("/{own}/"),
                }),
                _ => match self.values.get(&name) {
                    Some(value) => value.clone(),
                    None => self.names.contains(&name).then(String::new),
                },
            };
            known &= value.is_some();
            value.unwrap_or_default()
        });
        (known && !plain.contains("$(") && !plain.contains("@(")).then(|| plain.into_owned())
    }

    /// Whether all conditions hold, if that is known.
    fn holds(&self, at: &str, conditions: &Value) -> Option<bool> {
        let mut result = Some(true);
        for text in super::rows(conditions).filter_map(Value::as_str) {
            let tokens: Vec<_> = TOKEN.find_iter(text).map(|m| m.as_str()).collect();
            let mut rest = &tokens[..];
            let value = match text.trim().is_empty() {
                true => Some(true),
                false => self.either(at, &mut rest).filter(|_| rest.is_empty()),
            };
            match value {
                Some(false) => return Some(false),
                None => result = None,
                _ => {}
            }
        }
        result
    }

    fn either(&self, at: &str, rest: &mut &[&str]) -> Option<bool> {
        let mut value = self.both(at, rest);
        while rest.first().is_some_and(|t| t.eq_ignore_ascii_case("or")) {
            *rest = &rest[1..];
            let next = self.both(at, rest);
            value = match (value, next) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            };
        }
        value
    }

    fn both(&self, at: &str, rest: &mut &[&str]) -> Option<bool> {
        let mut value = self.single(at, rest);
        while rest.first().is_some_and(|t| t.eq_ignore_ascii_case("and")) {
            *rest = &rest[1..];
            let next = self.single(at, rest);
            value = match (value, next) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        value
    }

    fn single(&self, at: &str, rest: &mut &[&str]) -> Option<bool> {
        let (&first, tail) = rest.split_first()?;
        *rest = tail;
        match first {
            "!" => return self.single(at, rest).map(|v| !v),
            "(" => {
                let value = self.either(at, rest);
                if rest.first() == Some(&")") {
                    *rest = &rest[1..];
                }
                return value;
            }
            _ => {}
        }
        let operand = |token: &str| self.expand(at, token.trim_matches('\''));
        let left = operand(first);
        let Some((operator @ ("==" | "!="), tail)) = rest.split_first().map(|(o, t)| (*o, t))
        else {
            let value = left?.to_ascii_lowercase();
            return match value.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            };
        };
        let (&second, tail) = tail.split_first()?;
        *rest = tail;
        let equal = left?.eq_ignore_ascii_case(&operand(second)?);
        Some(equal == (operator == "=="))
    }

    /// Properties and imports come first, items use their final values.
    fn read(&mut self, path: &str) {
        let Some((path, file)) = self.files.get_key_value(path) else {
            return;
        };
        if self.order.len() == MAX_IMPORTS || self.order.contains(&path) {
            return;
        }
        self.order.push(path);
        for row in super::rows(&file["msbuild"]) {
            match row[0].as_str() {
                Some("set") => {
                    let holds = self.holds(path, &row[3]);
                    if holds == Some(false) {
                        continue;
                    }
                    let name = row[1].as_str().unwrap_or_default().to_ascii_lowercase();
                    let value = row[2].as_str().and_then(|v| self.expand(path, v));
                    self.values.insert(name, value.filter(|_| holds.is_some()));
                }
                Some("import") if self.holds(path, &row[2]) == Some(true) => {
                    let target = row[1].as_str().and_then(|p| self.expand(path, p));
                    if let Some(target) = target.and_then(|t| normal(folder(path), &t)) {
                        self.read(&target);
                    }
                }
                Some("using") => self.using.push((path, row)),
                Some("open") => self.open.push((path, row)),
                _ => {}
            }
        }
    }

    fn directives(&self) -> BTreeSet<Directive<'a>> {
        let mut found = BTreeSet::new();
        for &(path, row) in &self.using {
            let holds = self.holds(path, &row[5]);
            let split = |value: &Value| -> Vec<String> {
                let text = value.as_str().and_then(|v| self.expand(path, v));
                let text = text.unwrap_or_default();
                let parts = text.split(';').map(str::trim).filter(|p| !p.is_empty());
                parts.map(str::to_owned).collect()
            };
            for gone in split(&row[2]) {
                if holds != Some(false) {
                    found.retain(|d: &Directive<'_>| d.path != gone);
                }
            }
            if holds == Some(true) {
                found.extend(split(&row[1]).into_iter().map(|path| Directive {
                    path,
                    is_static: row[3] == true,
                    alias: row[4].as_str(),
                }));
            }
        }
        found
    }
}

/// Read all projects with this extension, with what they import.
fn load<'a, T: Send>(
    files: &'a Files,
    extension: &str,
    each: impl Fn(&'a str, Project<'_, 'a>) -> T + Sync,
) -> Vec<T> {
    let mut names = BTreeSet::new();
    let own = || files.iter().filter(|(p, _)| p.ends_with(extension));
    if own().next().is_none() {
        return vec![];
    }
    // Projects of another language say nothing about these.
    let projects = [".csproj", ".vbproj"];
    let other = |p: &str| !p.ends_with(extension) && projects.iter().any(|e| p.ends_with(e));
    for (_, file) in files.iter().filter(|(p, _)| !other(p)) {
        let rows = super::rows(&file["msbuild"]).filter(|r| r[0] == "set");
        names.extend(rows.filter_map(|r| Some(r[1].as_str()?.to_ascii_lowercase())));
    }
    let read = |(path, file): &(&'a str, &'a Value)| {
        let path: &'a str = path;
        // A project that builds for several frameworks has a value for each.
        let several =
            super::rows(&file["msbuild"]).any(|r| r[0] == "set" && r[1] == "TargetFrameworks");
        let mut project = Project {
            files,
            names: &names,
            values: HashMap::new(),
            order: Vec::new(),
            using: Vec::new(),
            open: Vec::new(),
        };
        let stem = path.rsplit('/').next().unwrap_or(path);
        let stem = stem.trim_end_matches(extension).to_owned();
        project
            .values
            .insert("msbuildprojectname".into(), Some(stem));
        if several {
            project.values.insert("targetframework".into(), None);
        }
        let above =
            std::iter::successors(Some(folder(path)), |f| (!f.is_empty()).then(|| folder(f)));
        let nearest = |name: &str| {
            let mut paths = above.clone().map(|f| match f {
                "" => name.to_owned(),
                _ => format!("{f}/{name}"),
            });
            paths.find(|p| files.contains_key(p))
        };
        for part in [
            nearest("Directory.Build.props"),
            Some(path.to_string()),
            nearest("Directory.Build.targets"),
        ] {
            project.read(part.as_deref().unwrap_or_default());
        }
        each(path, project)
    };
    let all: Vec<_> = own().collect();
    parallel::map(&all, read)
}

/// Directives of all projects by their directory. Projects in one directory share its
/// files, so only what all of them have counts.
pub(super) fn projects(files: &Files) -> BTreeMap<&str, BTreeSet<Directive<'_>>> {
    let mut found: BTreeMap<&str, BTreeSet<Directive<'_>>> = BTreeMap::new();
    for (path, own) in load(files, ".csproj", |path, project| {
        (path, project.directives())
    }) {
        found
            .entry(folder(path))
            .and_modify(|all| all.retain(|d| own.contains(d)))
            .or_insert(own);
    }
    found
}

/// What a VB.NET project gives to its files.
#[derive(Clone, Debug, Default)]
pub(in crate::resolve) struct Basic {
    /// Directory of the project.
    pub folder: String,
    /// Namespace around all declarations.
    pub root: String,
    /// Namespaces and types that all files import.
    pub open: Vec<String>,
}

/// VB.NET projects. Of several in one directory, the first counts.
pub(in crate::resolve) fn basics(files: &Files) -> Vec<Basic> {
    let mut found = load(files, ".vbproj", |path, project| {
        let mut open = Vec::new();
        for &(at, row) in &project.open {
            let name = row[1].as_str().and_then(|n| project.expand(at, n));
            open.extend(name.filter(|_| project.holds(at, &row[2]) == Some(true)));
        }
        let name = |key| project.values.get(key).cloned().flatten();
        // Without a value, the name of the project counts.
        let root = name("rootnamespace").or_else(|| {
            let sets = |r: &Value| r[0] == "set" && r[1] == "RootNamespace";
            let written = super::rows(&files.get(path)?["msbuild"]).any(sets);
            name("msbuildprojectname").filter(|_| !written)
        });
        Basic {
            folder: folder(path).to_owned(),
            root: root.unwrap_or_default(),
            open,
        }
    });
    found.dedup_by(|b, a| a.folder == b.folder);
    found
}

/// Directives for one source file, from the nearest project above it.
pub(super) fn of<'p, 'a>(
    projects: &'p BTreeMap<&'a str, BTreeSet<Directive<'a>>>,
    path: &str,
) -> impl Iterator<Item = &'p Directive<'a>> {
    let mut above =
        std::iter::successors(Some(folder(path)), |f| (!f.is_empty()).then(|| folder(f)));
    above.find_map(|f| projects.get(f)).into_iter().flatten()
}
