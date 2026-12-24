// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration a name of PowerShell means.
//!
//! PowerShell finds a command when it runs, by a name in any letter case. The first place
//! that has the name decides: the function around the call, the file, the files that it
//! loads, its module, the files that load it, and then the project if only one declaration
//! there has the name. Where two fit in one place there is no link.

use super::{list, loads::Loads, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

/// Commands of PowerShell and common programs. A function with such a name elsewhere in the
/// project is probably not meant.
const OUTSIDE: &str = " add-content add-member add-type clear-content clear-host clear-item \
    clear-variable compare-object convertfrom-csv convertfrom-json convertfrom-stringdata \
    convertto-csv convertto-html convertto-json convertto-xml copy-item export-clixml \
    export-csv export-modulemember foreach-object format-list format-table format-wide \
    get-acl get-alias get-childitem get-ciminstance get-command get-content get-credential \
    get-culture get-date get-event get-filehash get-help get-host get-item get-itemproperty \
    get-itempropertyvalue get-job get-location get-member get-module get-process get-random \
    get-service get-unique get-variable get-wmiobject group-object import-clixml import-csv \
    import-module import-powershelldatafile invoke-command invoke-expression invoke-item \
    invoke-restmethod invoke-webrequest join-path join-string measure-command measure-object \
    move-item new-alias new-guid new-item new-itemproperty new-module new-object new-pssession \
    new-timespan new-variable out-default out-file out-host out-null out-string pop-location \
    push-location read-host receive-job register-engineevent register-objectevent remove-item \
    remove-itemproperty remove-job remove-module remove-variable rename-item resolve-path \
    select-object select-string select-xml set-acl set-alias set-content set-executionpolicy \
    set-item set-itemproperty set-location set-strictmode set-variable sort-object split-path \
    start-job start-process start-service start-sleep start-transcript stop-job stop-process \
    stop-service tee-object test-connection test-modulemanifest test-path trace-command \
    unblock-file update-typedata wait-event wait-job wait-process where-object write-debug \
    write-error write-host write-information write-output write-progress write-verbose \
    write-warning git curl wget tar npm node python pip dotnet docker cmd sh bash ls cd cp mv \
    rm cat echo type dir copy del md mkdir rmdir sort where select foreach man more help pause \
    prompt clear cls kill ps pwd start sleep tee history % ? h r ii iex irm iwr gci gc sc ni ri \
    mi ci si gi gp sp fl ft fw oh write diff compare measure group gm gv sv sls rv set ";

struct Function<'a> {
    file: usize,
    node: &'a Value,
    /// Only seen in the function around it.
    hidden: bool,
    /// The lines of that function.
    within: Option<(u64, u64)>,
    /// Declared in a script block, as in a Pester test. No other file sees it.
    block: bool,
    /// The lines where that block makes it known. All of the file if there are none.
    area: Option<(u64, u64)>,
}

struct Class<'a> {
    file: usize,
    node: &'a Value,
    row: &'a Value,
}

struct File<'a> {
    path: &'a str,
    group: Option<&'a str>,
}

pub(super) struct Index<'a> {
    files: Vec<File<'a>>,
    at: FastMap<&'a str, usize>,
    functions: FastMap<&'a str, Vec<Function<'a>>>,
    aliases: FastMap<&'a str, Vec<&'a str>>,
    classes: FastMap<String, Vec<Class<'a>>>,
    /// Files by path in lower case.
    paths: FastMap<String, usize>,
    /// Modules by name in lower case.
    modules: FastMap<String, Vec<usize>>,
    loads: Loads,
    lists: Vec<&'a [Value]>,
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rfind('.').map_or(name, |at| &name[..at])
}

fn lines(node: &Value) -> (u64, u64) {
    let line = |key: &str| node[key].as_u64().unwrap_or_default();
    (line("startLine"), line("endLine"))
}

/// The method whose parameters have the types of the most arguments, if there is only one.
fn overload<'m>(all: &[&'m Value], kinds: &Value) -> Option<&'m Value> {
    let score = |method: &Value| {
        let pairs = list(&method[1]).zip(list(kinds));
        pairs
            .filter(|(own, arg)| own.is_string() && own == arg)
            .count()
    };
    let best = all.iter().map(|m| score(m)).max().filter(|n| *n > 0)?;
    super::unique(all.iter().copied().filter(|m| score(m) == best))
}

/// The only one of a list, or nothing.
enum Found<T> {
    None,
    One(T),
    Many,
}

fn only<T>(mut all: impl Iterator<Item = T>) -> Found<T> {
    match (all.next(), all.next()) {
        (None, _) => Found::None,
        (Some(one), None) => Found::One(one),
        _ => Found::Many,
    }
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files: Vec::new(),
            at: FastMap::default(),
            functions: FastMap::default(),
            aliases: FastMap::default(),
            classes: FastMap::default(),
            paths: FastMap::default(),
            modules: FastMap::default(),
            loads: Loads::default(),
            lists: Vec::new(),
        };
        let mut groups = FastSet::default();
        let mut facts = Vec::new();
        for (path, file) in files.iter() {
            let own = &file["powershell"];
            if !own.is_object() {
                continue;
            }
            let at = index.files.len();
            let lower = path.to_lowercase();
            if lower.ends_with(".psm1") || lower.ends_with(".psd1") && own["loads"].is_array() {
                groups.insert(folder(path));
                let name = stem(&lower).to_owned();
                index.modules.entry(name).or_default().push(at);
            }
            index.paths.insert(lower, at);
            index.at.insert(path, at);
            index.files.push(File { path, group: None });
            facts.push(own);
            index
                .lists
                .extend(file["nodes"].as_array().map(Vec::as_slice));
            let ends = |n: &Value| Some(lines(&file["nodes"][n.as_u64()? as usize]));
            let node = |n: &Value| Some(&file["nodes"][n.as_u64()? as usize]);
            for row in list(&own["functions"]) {
                if let (Some(name), Some(node)) = (row[0].as_str(), node(&row[1])) {
                    let (hidden, block) = (row[2] == true, row[3] == true);
                    let area = row[5][0].as_u64().zip(row[5][1].as_u64());
                    let within = ends(&row[4]).filter(|_| hidden);
                    let known = index.functions.entry(name).or_default();
                    known.push(Function {
                        file: at,
                        node,
                        hidden,
                        within,
                        block,
                        area,
                    });
                }
            }
            for row in list(&own["classes"]) {
                if let (Some(name), Some(node)) = (row[0].as_str(), node(&row[1])) {
                    let known = index.classes.entry(name.to_lowercase()).or_default();
                    known.push(Class {
                        file: at,
                        node,
                        row,
                    });
                }
            }
            for row in list(&own["aliases"]) {
                if let (Some(from), Some(to)) = (row[0].as_str(), row[1].as_str()) {
                    let known = index.aliases.entry(from).or_default();
                    if !known.iter().any(|k| k.eq_ignore_ascii_case(to)) {
                        known.push(to);
                    }
                }
            }
        }
        index.loads = Loads::new(index.files.len());
        for (at, own) in facts.iter().enumerate() {
            let path = index.files[at].path;
            let mut up = folder(path);
            index.files[at].group = loop {
                if groups.contains(up) {
                    break Some(up);
                }
                if up.is_empty() {
                    break None;
                }
                up = folder(up);
            };
            for load in list(&own["loads"]) {
                let Some(name) = load[0].as_str() else {
                    continue;
                };
                let found = match load[2] == "module" {
                    true => index.module(name),
                    false => index.file(path, name, load[1] == true),
                };
                if let Some(found) = found {
                    index.loads.add(at, found);
                }
            }
        }
        index
    }

    /// The module with a name. A manifest stands for the module beside it.
    fn module(&self, name: &str) -> Option<usize> {
        let all = self.modules.get(&name.to_lowercase())?;
        let path = |at: usize| self.files[at].path;
        let first = folder(path(all[0]));
        if all.iter().any(|m| folder(path(*m)) != first) {
            return None;
        }
        let manifest = all
            .iter()
            .find(|m| path(**m).to_lowercase().ends_with(".psd1"));
        manifest.or(all.first()).copied()
    }

    /// The file that a path means, from the folder of a script or from the root.
    fn file(&self, from: &str, path: &str, anchored: bool) -> Option<usize> {
        let near = self.try_file(folder(from), path);
        if anchored || near.is_some() {
            return near;
        }
        self.try_file("", path)
    }

    fn try_file(&self, base: &str, path: &str) -> Option<usize> {
        let whole = join(base, path)?.to_lowercase();
        let name = whole.rsplit('/').next()?;
        let ends = ["", ".ps1", ".psm1", ".psd1"];
        let mut tries = ends.iter().map(|end| format!("{whole}{end}"));
        let found = tries.find_map(|path| self.paths.get(&path).copied());
        found.or_else(|| {
            let inner = [".psd1", ".psm1"].map(|end| format!("{whole}/{name}{end}"));
            inner.iter().find_map(|path| self.paths.get(path).copied())
        })
    }

    /// The nearest place that has one of `all`.
    fn nearest<'t, T>(
        &self,
        from: usize,
        all: &'t [T],
        file: impl Fn(&T) -> usize,
    ) -> Option<&'t T> {
        let group = self.files[from].group;
        let places: [&dyn Fn(usize) -> bool; 5] = [
            &|f| f == from,
            &|f| self.loads.loaded(from).contains(&f),
            &|f| group.is_some() && self.files[f].group == group,
            &|f| self.loads.around(from).contains(&f),
            &|_| true,
        ];
        for place in places {
            match only(all.iter().filter(|t| place(file(t)))) {
                Found::One(one) => return Some(one),
                Found::Many => return None,
                Found::None => {}
            }
        }
        None
    }

    fn function(&self, from: usize, name: &str, line: u64) -> Option<&'a Value> {
        let all = self.functions.get(name)?;
        let own = || all.iter().filter(|f| f.file == from);
        // Functions in a function, the innermost first.
        let inner = own().filter(|f| f.hidden);
        let mut near: Vec<_> = inner
            .filter_map(|f| {
                let (start, end) = f.within?;
                (start..=end)
                    .contains(&line)
                    .then_some((end - start, f.node))
            })
            .collect();
        near.sort_by_key(|(size, _)| *size);
        match near[..] {
            [(a, _), (b, _), ..] if a == b => return None,
            [(_, node), ..] => return Some(node),
            _ => {}
        }
        // Then those of the smallest script block around it. The last one before it counts.
        let size = |f: &Function| f.area.map_or(u64::MAX, |(start, end)| end - start);
        let seen = |f: &&Function| {
            !f.hidden && f.block && f.area.is_none_or(|(a, b)| (a..=b).contains(&line))
        };
        if let Some(least) = own().filter(seen).map(size).min() {
            let near: Vec<_> = (own().filter(seen).filter(|f| size(f) == least))
                .map(|f| f.node)
                .collect();
            let before = near.iter().filter(|n| lines(n).0 <= line);
            let last = before.max_by_key(|n| lines(n).0).copied();
            return last.or_else(|| near.first().copied().filter(|_| near.len() == 1));
        }
        let open: Vec<_> = own().filter(|f| !f.hidden && !f.block).collect();
        match open[..] {
            [] => {}
            [one] => return Some(one.node),
            _ => return None,
        }
        let shared: Vec<_> = all.iter().filter(|f| !f.hidden && !f.block).collect();
        let found = self.nearest(from, &shared, |f| f.file)?;
        let far = !self.loads.loaded(from).contains(&found.file)
            && !self.loads.around(from).contains(&found.file)
            && (self.files[found.file].group.is_none()
                || self.files[found.file].group != self.files[from].group);
        let outside = || OUTSIDE.split_ascii_whitespace().any(|o| o == name);
        (!far || !outside()).then_some(found.node)
    }

    fn command(&self, from: usize, site: &Value, name: &str) -> Option<&'a Value> {
        if let Some(module) = site["module"].as_str() {
            self.modules.get(&module.to_lowercase())?;
        }
        let line = site["line"].as_u64().unwrap_or_default();
        let mut name = name.to_lowercase();
        for _ in 0..4 {
            if self.functions.contains_key(&*name) {
                return self.function(from, &name, line);
            }
            let [to] = self.aliases.get(&*name)?[..] else {
                return None;
            };
            name = to.to_lowercase();
        }
        None
    }

    fn class(&self, from: usize, name: &str) -> Option<&Class<'a>> {
        let all = self.classes.get(&name.trim().to_lowercase())?;
        self.nearest(from, all, |c| c.file)
    }

    /// The class and those that it extends.
    fn line_of(&self, from: usize, name: &str) -> Vec<&Class<'a>> {
        let mut found: Vec<&Class> = Vec::new();
        let mut next = self.class(from, name);
        while let Some(class) = next.filter(|c| !found.iter().any(|f| std::ptr::eq(*f, *c))) {
            found.push(class);
            let mut bases = list(&class.row[2]).filter_map(Value::as_str);
            next = bases.find_map(|base| self.class(class.file, base));
        }
        found
    }

    /// The type of a member, and the file that writes it.
    fn step(&self, from: usize, owner: &str, step: &str) -> Option<(usize, String)> {
        if step == "[]" {
            let owner = owner.trim();
            let inner = owner.strip_suffix("[]").or_else(|| {
                let (list, inner) = owner.split_once('[')?;
                let list = list.rsplit('.').next()?.to_lowercase();
                let one = matches!(
                    &*list,
                    "list" | "collection" | "ienumerable" | "hashset" | "queue" | "stack"
                );
                one.then(|| inner.strip_suffix(']'))?
            });
            return Some((from, inner?.to_owned()));
        }
        for class in self.line_of(from, owner) {
            let own = match step.strip_suffix("()") {
                Some(method) => {
                    let mut all = list(&class.row[4]).filter(|m| m[0] == method);
                    all.find_map(|m| m[3].as_str())
                }
                None => class.row[3][step][0].as_str(),
            };
            if let Some(own) = own {
                return Some((class.file, own.to_owned()));
            }
        }
        None
    }

    fn method(&self, from: usize, site: &Value, name: &str) -> Option<&'a Value> {
        let (mut at, mut owner) = (from, site["type"].as_str()?.to_owned());
        for step in list(&site["steps"]) {
            (at, owner) = self.step(at, &owner, step.as_str()?)?;
        }
        let name = name.to_lowercase();
        let count = site["count"].as_u64().unwrap_or_default() as usize;
        for class in self.line_of(at, &owner) {
            let all: Vec<_> = list(&class.row[4]).filter(|m| m[0] == *name).collect();
            let fit = match all[..] {
                [] => continue,
                [one] => one,
                _ => {
                    let fits = |m: &&&Value| list(&m[1]).count() == count;
                    let fit: Vec<_> = all.iter().filter(fits).copied().collect();
                    match fit[..] {
                        [one] => one,
                        _ => overload(&fit, &site["kinds"])?,
                    }
                }
            };
            return self.place(class.file, fit[2].as_u64()? as usize);
        }
        None
    }

    fn place(&self, file: usize, node: usize) -> Option<&'a Value> {
        self.lists.get(file)?.get(node)
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let from = *self.at.get(path)?;
        let name = site["referenceName"].as_str()?;
        let node = match site["want"].as_str()? {
            "command" => self.command(from, site, name)?,
            "type" => self.class(from, name)?.node,
            "method" => self.method(from, site, name)?,
            "static" => {
                let member = name.to_lowercase();
                let all = self.line_of(from, site["type"].as_str()?);
                let mut rows = all.iter().map(|c| (c.file, &c.row[3][&*member]));
                let (file, row) = rows.find(|(_, row)| row[2] == true)?;
                self.place(file, row[1].as_u64()? as usize)?
            }
            "module" => self.place(self.module(name)?, 0)?,
            _ => {
                let found = self.file(path, site["path"].as_str()?, site["anchored"] == true)?;
                self.place(found, 0).filter(|_| found != from)?
            }
        };
        Some(Hit::qualified(node))
    }
}

#[cfg(test)]
mod tests;
