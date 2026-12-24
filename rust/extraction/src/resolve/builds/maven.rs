// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the names of a `pom.xml` mean, as Maven reads a project with its parents.

use super::{node, rows, Out};
use crate::files::{FastMap, FastSet, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

/// Parents and properties that name each other end here.
const DEPTH: usize = 24;

struct Pom<'a> {
    path: &'a str,
    facts: &'a Value,
    module: &'a Value,
    parent: Option<usize>,
    /// The first pom of its build, by the modules that name each other.
    build: usize,
    names: FastMap<&'a str, Vec<Name<'a>>>,
    /// When each profile is active: `on`, `default`, `machine` or `off`.
    profiles: Vec<&'a str>,
}

/// A declaration of a property.
#[derive(Clone, Copy)]
struct Name<'a> {
    value: &'a str,
    node: &'a Value,
    profile: Option<usize>,
}

/// What a property means in one pom.
enum Meaning<'a> {
    /// The declaration that holds without options, on any machine.
    One(Name<'a>),
    /// These could hold.
    Some(Vec<Name<'a>>),
    /// The parent decides.
    None,
}

impl<'a> Pom<'a> {
    /// The declaration that counts here for a use in the pom or in one of its profiles. A
    /// profile that needs an option or a certain machine does not win over the others.
    fn meaning(&self, name: &str, inside: Option<usize>) -> Meaning<'a> {
        let Some(all) = self.names.get(name) else {
            return Meaning::None;
        };
        let state = |at: usize| self.profiles.get(at).copied().unwrap_or("off");
        let has = |state: &str| self.profiles.contains(&state);
        // Those by default are only active if no other one of the pom is.
        let default = match inside {
            Some(at) if state(at) != "default" => "off",
            Some(_) => "on",
            None if has("on") => "off",
            None if has("machine") => "maybe",
            None => "on",
        };
        let state = |at: usize| match state(at) {
            _ if inside == Some(at) => "on",
            "default" => default,
            state => state,
        };
        let of = |wanted: &str| {
            let fits = |n: &&Name| n.profile.is_some_and(|at| state(at) == wanted);
            all.iter().copied().filter(|n| fits(&n)).collect::<Vec<_>>()
        };
        let plain = all.iter().copied().rfind(|n| n.profile.is_none());
        let on = of("on").last().copied();
        let mut open = match on {
            // Inside of a profile, a later one can be active as well.
            Some(on) if inside.is_some() && on.profile == inside => {
                let mut later = of("machine");
                later.retain(|n| n.profile > on.profile);
                later
            }
            Some(_) => Vec::new(),
            None => of("maybe"),
        };
        match on.or(plain) {
            Some(one) if open.is_empty() => Meaning::One(one),
            one => {
                open.extend(one);
                if open.is_empty() {
                    Meaning::None
                } else {
                    Meaning::Some(open)
                }
            }
        }
    }
}

/// A pom, and the profile in it if there is one.
type Place = (usize, Option<usize>);

struct Index<'a> {
    poms: Vec<Pom<'a>>,
    at: FastMap<&'a str, usize>,
    modules: FastMap<(String, String), Vec<usize>>,
}

impl<'a> Index<'a> {
    fn new(files: &'a Files) -> Self {
        let mut index = Self {
            poms: Vec::new(),
            at: FastMap::default(),
            modules: FastMap::default(),
        };
        for (path, file) in files.iter() {
            let facts = &file["maven"];
            let Some(module) = rows(facts, "own")
                .next()
                .and_then(|own| node(file, &own[3]))
            else {
                continue;
            };
            let mut names: FastMap<_, Vec<_>> = FastMap::default();
            for row in rows(facts, "names") {
                if let (Some(name), Some(value), Some(node)) =
                    (row[0].as_str(), row[1].as_str(), node(file, &row[2]))
                {
                    let all = names.entry(name).or_default();
                    all.push(Name {
                        value,
                        node,
                        profile: row[3].as_u64().map(|at| at as usize),
                    });
                }
            }
            let at = index.poms.len();
            index.at.insert(path, at);
            index.poms.push(Pom {
                path,
                facts,
                module,
                parent: None,
                build: at,
                names,
                profiles: rows(facts, "profiles").filter_map(Value::as_str).collect(),
            });
        }
        index.builds();
        // A parent by its path comes first, since the group of a module can be that of its parent.
        for at in 0..index.poms.len() {
            index.poms[at].parent = index.parent(at, true);
        }
        for at in 0..index.poms.len() {
            let own = &index.poms[at].facts["own"][0];
            let group = index.own(at, 0, 0);
            let artifact = index.fill(at, own[1].as_str().unwrap_or_default(), None, 0);
            if let (Some(group), Some(artifact)) = (group, artifact) {
                index.modules.entry((group, artifact)).or_default().push(at);
            }
        }
        for at in 0..index.poms.len() {
            if index.poms[at].parent.is_none() {
                index.poms[at].parent = index.parent(at, false);
            }
        }
        index
    }

    /// The pom at a path of another one: a folder or a file.
    fn near(&self, from: usize, path: &str) -> Option<usize> {
        let path = join(folder(self.poms[from].path), &path.replace('\\', "/"))?;
        let inner = join(&path, "pom.xml")?;
        self.at
            .get(&*path)
            .or_else(|| self.at.get(&*inner))
            .copied()
    }

    fn builds(&mut self) {
        let mut links: Vec<Vec<usize>> = vec![Vec::new(); self.poms.len()];
        for at in 0..self.poms.len() {
            for row in rows(self.poms[at].facts, "children") {
                if let Some(child) = row[0].as_str().and_then(|path| self.near(at, path)) {
                    links[at].push(child);
                    links[child].push(at);
                }
            }
        }
        let mut seen = vec![false; self.poms.len()];
        for first in 0..self.poms.len() {
            let mut open = vec![first];
            let mut all = Vec::new();
            while let Some(at) = open.pop() {
                if !std::mem::replace(&mut seen[at], true) {
                    all.push(at);
                    open.extend(&links[at]);
                }
            }
            let root = all.iter().min_by_key(|at| self.poms[**at].path.len());
            if let Some(root) = root.copied() {
                all.iter().for_each(|at| self.poms[*at].build = root);
            }
        }
    }

    fn parent(&self, at: usize, by_path: bool) -> Option<usize> {
        let row = rows(self.poms[at].facts, "parent").next()?;
        let artifact = row[1].as_str()?;
        if by_path {
            let path = row[3].as_str().unwrap_or("../pom.xml");
            let found = self
                .near(at, path)
                .filter(|p| !path.is_empty() && *p != at)?;
            let own = &self.poms[found].facts["own"][0];
            let group = |row: &Value, above: &Value| {
                let group = row[0].as_str().or(above[0].as_str());
                group.map(str::to_owned)
            };
            let above = &self.poms[found].facts["parent"][0];
            let same = own[1] == artifact && group(row, &Value::Null) == group(own, above);
            return (same && self.same_version((at, None), &row[2], found)).then_some(found);
        }
        self.module((at, None), row[0].as_str()?, artifact, &row[2])
            .filter(|found| *found != at)
    }

    /// The group (0) or version (2) of a module, which can be that of its parent.
    fn own(&self, at: usize, part: usize, depth: usize) -> Option<String> {
        let facts = self.poms[at].facts;
        let own = facts["own"][0][part].as_str();
        let text = own.or_else(|| facts["parent"][0][part].as_str())?;
        self.fill(at, text, None, depth)
    }

    /// The text with the values of properties in it. `None` if one is not known for sure.
    fn fill(&self, at: usize, text: &str, inside: Option<usize>, depth: usize) -> Option<String> {
        if depth > DEPTH {
            return None;
        }
        let Some(start) = text.find("${") else {
            return Some(text.to_owned());
        };
        let end = start + text[start..].find('}')?;
        let name = &text[start + 2..end];
        let short = (name.strip_prefix("project.")).or_else(|| name.strip_prefix("pom."));
        let above = &self.poms[at].facts["parent"][0];
        let value = match short.unwrap_or(name) {
            "groupId" => self.own(at, 0, depth + 1)?,
            "version" => self.own(at, 2, depth + 1)?,
            "artifactId" => self.poms[at].facts["own"][0][1].as_str()?.to_owned(),
            "parent.groupId" => self.fill(at, above[0].as_str()?, None, depth + 1)?,
            "parent.version" => self.fill(at, above[2].as_str()?, None, depth + 1)?,
            "parent.artifactId" => above[1].as_str()?.to_owned(),
            _ => {
                let all = self.names(at, name, inside)?;
                // Several that could hold have to agree.
                let value = all.first()?.value;
                if all.iter().any(|n| n.value != value) {
                    return None;
                }
                self.fill(at, value, inside, depth + 1)?
            }
        };
        let rest = self.fill(at, &text[end + 1..], inside, depth + 1)?;
        Some(format!("{}{value}{rest}", &text[..start]))
    }

    /// The declarations that a property can mean for a use in a pom or in one of its profiles:
    /// one if that is sure.
    fn names(&self, at: usize, name: &str, inside: Option<usize>) -> Option<Vec<Name<'a>>> {
        let (mut at, mut inside) = (at, inside);
        let mut open: Vec<Name> = Vec::new();
        for _ in 0..DEPTH {
            match self.poms[at].meaning(name, inside) {
                Meaning::One(one) => {
                    open.push(one);
                    return Some(open);
                }
                Meaning::Some(all) => {
                    let sure = all
                        .iter()
                        .any(|n| n.profile.is_none() || n.profile == inside);
                    open.extend(all);
                    if sure {
                        return Some(open);
                    }
                }
                Meaning::None => (),
            }
            match self.poms[at].parent {
                Some(parent) => (at, inside) = (parent, None),
                None => break,
            }
        }
        // One that may be off, and nothing for that case.
        None
    }

    /// False if both versions are known and differ, so that Maven takes one from elsewhere.
    fn same_version(&self, from: Place, version: &Value, target: usize) -> bool {
        let wanted = version
            .as_str()
            .and_then(|v| self.fill(from.0, v, from.1, 0));
        let range = |v: &str| v.starts_with(['[', '(']) || matches!(v, "LATEST" | "RELEASE");
        match (wanted, self.own(target, 2, 0)) {
            (Some(wanted), Some(own)) => range(&wanted) || wanted.contains('@') || wanted == own,
            _ => true,
        }
    }

    /// The version that the parents and the pom itself give to an artifact.
    fn managed(&self, from: usize, how: &str, group: &str, artifact: &str) -> Option<&'a Value> {
        let sorts: &[&str] = match how {
            "plugin" => &["pluginManaged"],
            _ => &["managed", "bom"],
        };
        let (mut at, mut steps) = (Some(from), 0);
        while let Some(pom) = at.filter(|_| steps < DEPTH) {
            for row in rows(self.poms[pom].facts, "needs") {
                let part = |i: usize| self.fill(from, row[i].as_str()?, None, 0);
                if row[0].as_str().is_some_and(|sort| sorts.contains(&sort))
                    && row[3].is_string()
                    && part(2).as_deref() == Some(artifact)
                    && part(1).as_deref() == Some(group)
                {
                    return Some(&row[3]);
                }
            }
            at = self.poms[pom].parent;
            steps += 1;
        }
        None
    }

    /// The module of the project that has this name.
    fn module(&self, from: Place, group: &str, artifact: &str, version: &Value) -> Option<usize> {
        let fill = |text| self.fill(from.0, text, from.1, 0);
        let key = (fill(group)?, fill(artifact)?);
        let all = self.modules.get(&key)?;
        let fits = |at: &usize| self.same_version(from, version, *at);
        let build = self.poms[from.0].build;
        let own: Vec<_> = (all.iter().copied())
            .filter(|at| self.poms[*at].build == build)
            .collect();
        if !own.is_empty() {
            let mut fit = own.into_iter().filter(fits);
            let first = fit.next()?;
            return fit.next().is_none().then_some(first);
        }
        // Another build of the project, but not one that is input for a test.
        let mut fit = all.iter().copied().filter(|at| {
            let root = folder(self.poms[self.poms[*at].build].path);
            let around = root.is_empty() || self.poms[from.0].path.starts_with(&format!("{root}/"));
            fits(at) && (around || !self.poms[*at].path.contains("src/"))
        });
        let first = fit.next()?;
        fit.next().is_none().then_some(first)
    }

    /// The declaration that a property means, if that is sure.
    fn property(&self, at: usize, name: &str, inside: Option<usize>) -> Option<&'a Value> {
        match self.names(at, name, inside)?[..] {
            [one] => Some(one.node),
            _ => None,
        }
    }
}

/// Group, artifact and version of all dependencies whose version is known for sure.
pub(crate) fn libraries(files: &Files) -> Vec<[String; 3]> {
    let index = Index::new(files);
    let mut all = Vec::new();
    for at in 0..index.poms.len() {
        for row in rows(index.poms[at].facts, "needs") {
            let inside = row[6].as_u64().map(|at| at as usize);
            let fill = |text: &str| index.fill(at, text, inside, 0);
            let (Some(how), Some(group), Some(artifact)) = (
                row[0].as_str(),
                row[1].as_str().and_then(fill),
                row[2].as_str().and_then(fill),
            ) else {
                continue;
            };
            if how != "dependency" {
                continue;
            }
            let version = match row[3].as_str() {
                Some(version) => fill(version),
                None => index
                    .managed(at, how, &group, &artifact)
                    .and_then(|v| fill(v.as_str()?)),
            };
            all.extend(version.map(|version| [group, artifact, version]));
        }
    }
    all
}

pub(super) fn link(files: &Files, out: &mut Out) {
    let index = Index::new(files);
    for (at, pom) in index.poms.iter().enumerate() {
        let module = |found: usize| index.poms[found].module;
        if let (Some(parent), Some(row)) = (pom.parent, rows(pom.facts, "parent").next()) {
            out.add(pom.module, module(parent), "imports", &row[4], &row[5]);
        }
        for row in rows(pom.facts, "children") {
            let child = row[0].as_str().and_then(|path| index.near(at, path));
            if let Some(child) = child {
                out.add(pom.module, module(child), "references", &row[1], &row[2]);
            }
        }
        let mut known = FastSet::default();
        for row in rows(pom.facts, "needs") {
            let (Some(how), Some(group), Some(artifact)) =
                (row[0].as_str(), row[1].as_str(), row[2].as_str())
            else {
                continue;
            };
            let inside = row[6].as_u64().map(|at| at as usize);
            let mut version = &row[3];
            if version.is_null() && matches!(how, "dependency" | "plugin") {
                let fill = |text| index.fill(at, text, inside, 0);
                let name = (fill(group), fill(artifact));
                if let (Some(group), Some(artifact)) = name {
                    if index
                        .modules
                        .contains_key(&(group.clone(), artifact.clone()))
                    {
                        let managed = index.managed(at, how, &group, &artifact);
                        version = managed.unwrap_or(version);
                    }
                }
            }
            if let Some(found) = index.module((at, inside), group, artifact, version) {
                let kind = match how {
                    "managed" | "pluginManaged" => "references",
                    _ => "imports",
                };
                out.add(pom.module, module(found), kind, &row[4], &row[5]);
            }
        }
        for row in rows(pom.facts, "uses") {
            let Some(name) = row[0].as_str() else {
                continue;
            };
            if known.insert((name, row[1].as_u64())) {
                let inside = row[3].as_u64().map(|at| at as usize);
                if let Some(found) = index.property(at, name, inside) {
                    out.add(pom.module, found, "references", &row[1], &row[2]);
                }
            }
        }
    }
}
