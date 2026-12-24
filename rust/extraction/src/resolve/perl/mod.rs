// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration a name of Perl means.
//!
//! A function belongs to a package. It is the one that the package declares, or one that it
//! imports by name, by tag or by default. A method is looked up as Perl does: in the class,
//! its roles and its parents. The class of a receiver is known if it is written, is the
//! invocant, or comes from calls whose results are known. Otherwise there is no link.

use std::cell::Cell;

use super::{list, loads::Loads, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

/// How many calls and packages one name is followed through.
const DEPTH: usize = 12;

/// How many values are looked at to answer for one name.
const STEPS: usize = 3_000;

/// Methods that every class has.
const EVERY: &[&str] = &[
    "new", "can", "isa", "DOES", "does", "VERSION", "import", "meta",
];

/// Modules that give functions and no objects.
const PLAIN: &[&str] = &[
    "Carp",
    "Cwd",
    "Data::Dumper",
    "Encode",
    "Exporter",
    "Fcntl",
    "File::Basename",
    "File::Copy",
    "File::Path",
    "File::Spec",
    "File::Spec::Functions",
    "FindBin",
    "List::Util",
    "POSIX",
    "Scalar::Util",
    "Socket",
    "Storable",
    "Symbol",
    "Sys::Hostname",
    "Test::Builder",
    "Test::Deep",
    "Test::Exception",
    "Test::Fatal",
    "Test::More",
    "Test::Simple",
    "Test::Warn",
    "Text::ParseWords",
    "Time::HiRes",
    "Time::Local",
    "base",
    "parent",
];

/// Methods of a handle, which every file can have.
const HANDLE: &str = " autoflush binmode blocking close eof error fileno getc getline getlines \
    input_line_number open opened print printf read say seek stat sync syswrite sysread tell \
    truncate write ";

/// More classes than this for one value say nothing.
const CLASSES: usize = 12;

/// Names of methods that many libraries have, such as those of handles and databases.
const COMMON: &str = " new can isa does DOES VERSION import meta add all append as_string at \
    attr attributes autoflush base begin_work bind_param binmode blocking body bytes call check \
    child children class clear clone close code column columns commit config connect content copy \
    count create data date day debug decode delete describe destroy dir disconnect do dump each \
    elements encode end eof error errstr execute exists fatal fetch fetchall_arrayref \
    fetchrow_array fetchrow_arrayref fetchrow_hashref field file filename fileno find finish \
    first flush format get getc getline getlines grep handle has head header headers height host \
    hour id info init input insert is_success item items join key keys kind label last length \
    line lines list load log map match message method methods minute mode month name next node \
    now num number object open opened options out output param params parent parse path pop port \
    basename dirname context post prepare prev print printf process push put query quote read ref remove render replace \
    request reset response result rollback root rows run save say schema scheme search second \
    seek select set shift size sort source split start state status stop string stringify style \
    sub sync tag tell text time title token tokens to_string trace truncate type uc uri url user \
    value values version wait warn warning width write year ";

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    nodes: &'a [Value],
    test: bool,
}

#[derive(Clone, Copy)]
struct Sub<'a> {
    file: usize,
    package: &'a str,
    row: &'a Value,
}

type Place = (usize, usize);

pub(super) struct Index<'a> {
    files: Vec<File<'a>>,
    at: FastMap<&'a str, usize>,
    packages: FastMap<&'a str, Vec<Place>>,
    subs: FastMap<(&'a str, &'a str), Vec<Sub<'a>>>,
    /// Files by the last part of their path.
    names: FastMap<&'a str, Vec<usize>>,
    /// Whether all modules that a file loads are of the project or give no objects.
    closed: Vec<bool>,
    /// Packages by the class or role that they name as a parent.
    below: FastMap<&'a str, Vec<Place>>,
    loads: Loads,
    /// Names of methods that objects from outside of the project have.
    foreign: FastSet<&'a str>,
    /// Where each name is declared as a method.
    methods: FastMap<&'a str, Vec<Seen<'a>>>,
}

/// A class, seen from a file.
type Seen<'a> = (usize, &'a str);

fn tested(path: &str) -> bool {
    path.ends_with(".t")
        || path
            .split('/')
            .any(|p| matches!(p, "t" | "xt" | "tests" | "test"))
}

fn texts(value: &Value) -> impl Iterator<Item = &str> {
    list(value).filter_map(Value::as_str)
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

/// Whether the last parts of a path are `rest`.
fn ends(path: &str, rest: &str) -> bool {
    path.strip_suffix(rest)
        .is_some_and(|before| before.is_empty() || before.ends_with('/'))
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files: Vec::new(),
            at: FastMap::default(),
            packages: FastMap::default(),
            subs: FastMap::default(),
            names: FastMap::default(),
            closed: Vec::new(),
            below: FastMap::default(),
            loads: Loads::default(),
            foreign: FastSet::default(),
            methods: FastMap::default(),
        };
        for (path, file) in files.iter() {
            let facts = &file["perl"];
            if !facts.is_object() {
                continue;
            }
            let at = index.files.len();
            index.at.insert(path, at);
            let name = path.rsplit('/').next().unwrap_or(path);
            index.names.entry(name).or_default().push(at);
            index.files.push(File {
                path,
                facts,
                nodes: file["nodes"].as_array().map_or(&[], Vec::as_slice),
                test: tested(path),
            });
            for (i, package) in list(&facts["packages"]).enumerate() {
                if let Some(name) = package["name"].as_str() {
                    index.packages.entry(name).or_default().push((at, i));
                }
                for up in texts(&package["isa"]).chain(texts(&package["roles"])) {
                    index.below.entry(up).or_default().push((at, i));
                }
            }
            for row in list(&facts["subs"]) {
                let package = &facts["packages"][number(&row[0])]["name"];
                if let (Some(package), Some(name)) = (package.as_str(), row[1].as_str()) {
                    let number = number(&row[2]);
                    let kind = |n: usize| index.files[at].nodes.get(n).map(|n| &n["kind"]);
                    let owner = &facts["packages"][self::number(&row[0])]["node"];
                    let class = owner.as_u64().and_then(|n| kind(n as usize));
                    if class.is_some_and(|k| *k == "class")
                        || kind(number).is_some_and(|k| *k == "method")
                    {
                        let known = index.methods.entry(name).or_default();
                        if known.last() != Some(&(at, package)) {
                            known.push((at, package));
                        }
                    }
                    let known = index.subs.entry((package, name)).or_default();
                    known.push(Sub {
                        file: at,
                        package,
                        row,
                    });
                }
            }
        }
        index.loads = Loads::new(index.files.len());
        for at in 0..index.files.len() {
            let mut closed = true;
            for load in list(&index.files[at].facts["loads"]) {
                let found = match load.as_str() {
                    Some(name) => index.module(at, name),
                    None => load[0].as_str().and_then(|path| index.file(at, path)),
                };
                if let Some(found) = found {
                    index.loads.add(at, found);
                } else if !load.as_str().is_some_and(|name| PLAIN.contains(&name)) {
                    closed = false;
                }
            }
            index.closed.push(closed);
        }
        index.learn();
        index
    }

    /// Collect what is called on objects from outside: on a class that is not declared here,
    /// or on a value with another method that nothing here declares.
    fn learn(&mut self) {
        let subs: FastSet<&str> = self.subs.keys().map(|key| key.1).collect();
        let mut foreign = FastSet::default();
        for file in &self.files {
            for row in list(&file.facts["named"]) {
                let (Some(class), Some(name)) = (row[0].as_str(), row[1].as_str()) else {
                    continue;
                };
                if !self.packages.contains_key(class) && !subs.contains(class) {
                    foreign.insert(name);
                }
            }
            for names in list(&file.facts["called"]) {
                let other = |n: &str| !EVERY.contains(&n) && !self.methods.contains_key(n);
                if texts(names).any(other) {
                    foreign.extend(texts(names));
                }
            }
        }
        foreign.retain(|name| self.methods.contains_key(name));
        self.foreign = foreign;
    }

    /// The file that Perl would find under a relative path.
    fn file(&self, from: usize, path: &str) -> Option<usize> {
        let own = &self.files[from];
        let path = path.trim_start_matches("./");
        let name = path.rsplit('/').next()?;
        let all = self.names.get(name)?;
        let rest = path.trim_start_matches("../");
        let fit = |at: &&usize| {
            let file = &self.files[**at];
            ends(file.path, rest) && (own.test || !file.test)
        };
        let all: Vec<usize> = all.iter().filter(fit).copied().collect();
        if let [one] = all[..] {
            return Some(one);
        }
        let here = folder(own.path);
        let mut folders = Vec::new();
        for row in list(&own.facts["libraries"]) {
            let Some(path) = row[0].as_str() else {
                continue;
            };
            let base = if row[1] == true { here } else { "" };
            folders.extend(join(base, path));
        }
        // The library that the file itself is in.
        let mut up = here;
        while !up.is_empty() {
            folders.push(up.to_owned());
            folders.push(format!("{up}/lib"));
            up = folder(up);
        }
        folders.extend(["lib".to_owned(), String::new()]);
        folders.iter().find_map(|folder| {
            let whole = join(folder, path)?;
            all.iter().copied().find(|at| self.files[*at].path == whole)
        })
    }

    /// The file of a module. `A/Config.pm` is not the module `Config`.
    fn module(&self, from: usize, name: &str) -> Option<usize> {
        let found = self.file(from, &format!("{}.pm", name.replace("::", "/")))?;
        let own = self.packages.get(name)?;
        own.iter().any(|p| p.0 == found).then_some(found)
    }

    /// Where a package is declared, the most likely place first.
    fn places(&self, from: usize, name: &str) -> Vec<Place> {
        let Some(all) = self.packages.get(name) else {
            return Vec::new();
        };
        let own = |place: &&Place| place.0 == from;
        if name == "main" {
            let loaded = self.loads.loaded(from);
            let mut found: Vec<_> = all.iter().filter(own).copied().collect();
            let others = all.iter().filter(|p| p.0 != from && loaded.contains(&p.0));
            found.extend(others.filter(|p| !self.files[p.0].test || self.files[from].test));
            return found;
        }
        let mut found: Vec<_> = all.iter().filter(own).copied().collect();
        if let Some(module) = self.module(from, name) {
            let start = self.files[module].path;
            let rest = name.len() + ".pm".len() - name.matches("::").count();
            let library = &start[..start.len().saturating_sub(rest)];
            found.extend(all.iter().filter(|p| p.0 == module && p.0 != from));
            // A package can go on in other files of the library.
            let part = |p: &&Place| {
                let file = &self.files[p.0];
                p.0 != from && p.0 != module && file.path.starts_with(library) && !file.test
            };
            if found.iter().any(|p| p.0 == module) {
                found.extend(all.iter().filter(part));
                return found;
            }
        }
        if !found.is_empty() {
            return found;
        }
        let loaded = self.loads.loaded(from);
        found.extend(all.iter().filter(|p| loaded.contains(&p.0)));
        if found.is_empty() {
            let seen = |p: &&Place| self.files[from].test || !self.files[p.0].test;
            found.extend(all.iter().filter(seen));
            if found.iter().any(|p| p.0 != found[0].0) {
                return Vec::new();
            }
        }
        found
    }

    /// A sub that one of the places declares. The last one of a file counts.
    fn declared(&self, places: &[Place], package: &str, name: &str) -> Option<Sub<'a>> {
        let all = self.subs.get(&(package, name))?;
        places.iter().find_map(|place| {
            let mut own = all.iter().rev();
            own.find(|sub| sub.file == place.0).copied()
        })
    }

    fn row(&self, place: Place) -> &'a Value {
        &self.files[place.0].facts["packages"][place.1]
    }

    /// A function by its name in a package, with those that it imports.
    fn function(&self, from: usize, package: &str, name: &str, depth: usize) -> Option<Sub<'a>> {
        if depth == 0 {
            return None;
        }
        let places = self.places(from, package);
        if let Some(own) = self.declared(&places, package, name) {
            return Some(own);
        }
        for place in &places {
            let mut same = list(&self.row(*place)["aliases"]).filter(|a| a[0] == name);
            if let Some(alias) = same.next() {
                // One of two is taken when it runs.
                if same.next().is_none() {
                    let package = &self.files[place.0].facts["packages"][number(&alias[2])];
                    let other = alias[1].as_str()?;
                    return self.named(place.0, package["name"].as_str()?, other, depth - 1);
                }
                return None;
            }
        }
        for place in &places {
            // The last import of a name counts.
            let imports = self.row(*place)["imports"].as_array();
            for import in imports.into_iter().flatten().rev() {
                let Some(module) = import[0].as_str() else {
                    continue;
                };
                let written = texts(&import[1]).any(|n| n.trim_start_matches('&') == name);
                if !written && !self.exports(place.0, module, &import[1], name) {
                    continue;
                }
                let found = self.function(place.0, module, name, depth - 1);
                if found.is_some() || written {
                    return found;
                }
            }
        }
        None
    }

    /// Whether `use MODULE LIST` imports a name that is not in the list.
    fn exports(&self, from: usize, module: &str, names: &Value, name: &str) -> bool {
        let has = |list: &Value| texts(list).any(|n| n == name);
        self.places(from, module).iter().any(|place| {
            let row = self.row(*place);
            // An option such as `-strict` that is no group changes nothing.
            let known = |name: &str| {
                list(&row["tags"]).any(|t| name[1..] == *t[0].as_str().unwrap_or_default())
            };
            if names.is_null()
                || texts(names).all(|n| n.starts_with('-') && !known(n))
                    && texts(names).next().is_some()
            {
                return has(&row["default"]);
            }
            let mut tags = texts(names).filter_map(|n| n.strip_prefix([':', '-']));
            tags.any(|tag| {
                let listed = list(&row["tags"]).find(|t| t[0] == tag);
                match listed {
                    Some(listed) if list(&listed[1]).next().is_some() => has(&listed[1]),
                    _ if tag.eq_ignore_ascii_case("all") => {
                        has(&row["allowed"]) || has(&row["default"])
                    }
                    _ => tag == "DEFAULT" && has(&row["default"]),
                }
            })
        })
    }

    /// A function by a name that can have its package.
    fn named(&self, from: usize, package: &str, name: &str, depth: usize) -> Option<Sub<'a>> {
        match name.rsplit_once("::") {
            Some(("", name)) => self.function(from, "main", name, depth),
            Some((package, name)) => self.function(from, package, name, depth),
            None => self.function(from, package, name, depth),
        }
    }

    /// The class, its roles and its parents, in the order of the lookup.
    fn line(&self, start: Seen<'a>) -> Vec<(Seen<'a>, Vec<Place>)> {
        let mut found: Vec<(Seen, Vec<Place>)> = Vec::new();
        let mut open = vec![start];
        while let Some(class) = open.pop() {
            if found.len() > 64 || found.iter().any(|(f, _)| f.1 == class.1) {
                continue;
            }
            let places = self.places(class.0, class.1);
            let mut next = Vec::new();
            for key in ["roles", "isa"] {
                for place in &places {
                    next.extend(texts(&self.row(*place)[key]).map(|name| (place.0, name)));
                }
            }
            open.extend(next.into_iter().rev());
            found.push((class, places));
        }
        found
    }

    fn method(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let line = self.line(class);
        let mut all = line.iter();
        all.find_map(|(class, places)| self.inherited(*class, places, name))
    }

    /// A method that a class has itself.
    fn inherited(&self, class: Seen<'a>, places: &[Place], name: &str) -> Option<Sub<'a>> {
        self.declared(places, class.1, name).or_else(|| {
            let alias = |p: &Place| list(&self.row(*p)["aliases"]).any(|a| a[0] == name);
            let known = places.iter().any(alias);
            known.then(|| self.function(class.0, class.1, name, 3))?
        })
    }

    fn above(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let line = self.line(class);
        let mut all = line.iter().skip(1);
        all.find_map(|(class, places)| self.inherited(*class, places, name))
    }

    /// The method of a class below, if only one has it. A role or an abstract class calls
    /// what others have to declare.
    fn beneath(&self, class: Seen<'a>, name: &str) -> Option<Sub<'a>> {
        let mut seen = FastSet::default();
        let mut open = vec![class.1];
        let mut found: Option<Sub> = None;
        while let Some(up) = open.pop() {
            for place in self.below.get(up).into_iter().flatten() {
                if !seen.insert(*place) || seen.len() > 400 {
                    continue;
                }
                if self.files[place.0].test && !self.files[class.0].test {
                    continue;
                }
                let own = self.row(*place)["name"].as_str()?;
                match self.declared(&[*place], own, name) {
                    Some(_) if found.is_some() => return None,
                    Some(sub) => found = Some(sub),
                    None => open.push(own),
                }
            }
        }
        found
    }

    /// The classes that have all of the methods which are called on a value. A name that
    /// many libraries use says little alone.
    fn having(&self, from: usize, names: &[&str], sure: bool) -> Vec<Seen<'a>> {
        let known = |list: &str, name: &str| list.split_ascii_whitespace().any(|c| c == name);
        let telling = |name: &&&str| !known(COMMON, name);
        let few = names.iter().filter(|name| !known(HANDLE, name)).count() < 1;
        if names.iter().filter(telling).count() == 0 && (few || !sure && !self.closed[from]) {
            return Vec::new();
        }
        // The object can come from a library if the file loads one, unless a second method fits.
        // It does if a library is known to have all of the names.
        let real: Vec<_> = names.iter().filter(|n| !EVERY.contains(n)).collect();
        let enough = self.closed[from] || real.len() >= 2 && names.iter().any(|n| telling(&n));
        if !enough || real.iter().all(|n| self.foreign.contains(**n)) {
            return Vec::new();
        }
        let mut fit: Vec<Seen> = Vec::new();
        for name in names.iter().filter(|name| !EVERY.contains(name)) {
            let Some(all) = self.methods.get(name) else {
                return Vec::new();
            };
            if all.len() > 60 {
                continue;
            }
            for class in all {
                if self.files[class.0].test && !self.files[from].test
                    || fit.iter().any(|f| f.1 == class.1)
                {
                    continue;
                }
                // Each file of the tests can have a class of the same name.
                if self.files[class.0].test
                    && class.0 != from
                    && !self.loads.loaded(from).contains(&class.0)
                {
                    continue;
                }
                let has = |name: &&str| EVERY.contains(name) || self.method(*class, name).is_some();
                if names.iter().all(has) {
                    fit.push(*class);
                }
            }
        }
        // Of a class and those below it the first counts.
        let above = |a: &Seen<'a>, b: &Seen<'a>| {
            a.1 != b.1 && self.line(*b).iter().any(|(c, _)| c.1 == a.1)
        };
        let tops = fit.iter().filter(|c| !fit.iter().any(|b| above(b, c)));
        let tops: Vec<_> = tops.copied().collect();
        if tops.len() > CLASSES {
            return Vec::new();
        }
        tops
    }

    /// The classes that a value can have, from where it starts and the methods called on it.
    /// None if it comes from outside of the project.
    fn class(
        &self,
        from: usize,
        package: &'a str,
        value: &'a Value,
        invocant: &[Seen<'a>],
        depth: usize,
        left: &Cell<usize>,
    ) -> Option<Vec<Seen<'a>>> {
        if depth == 0 || left.get() == 0 {
            return Some(Vec::new());
        }
        left.set(left.get() - 1);
        let base = value[0].as_str()?;
        let result = |sub: Sub<'a>, class: &[Seen<'a>]| {
            let mut all: Vec<Seen> = Vec::new();
            let mut outside = false;
            for way in list(&sub.row[3]) {
                let some = self.class(sub.file, sub.package, way, class, depth - 1, left);
                outside |= some.is_none();
                for one in some.unwrap_or_default() {
                    if !all.iter().any(|a| a.1 == one.1) && all.len() < CLASSES {
                        all.push(one);
                    }
                }
            }
            (!outside || !all.is_empty()).then_some(all)
        };
        let mut classes = if let Some(open) = base.strip_prefix('?') {
            let names = &self.files[from].facts["called"][open.parse::<usize>().ok()?];
            let names: Vec<_> = texts(names).collect();
            // The next method in the row tells more.
            let sure = list(&value[1]).next().is_some();
            self.having(from, &names, sure)
        } else if let Some(name) = base.strip_prefix('&') {
            result(self.named(from, package, name, DEPTH)?, &[])?
        } else if base == "$" {
            invocant.to_vec()
        } else if self.packages.contains_key(base) {
            vec![(from, base)]
        } else {
            // `app->routes` calls the sub `app`.
            result(self.named(from, package, base, DEPTH)?, &[])?
        };
        for step in texts(&value[1]) {
            let (name, given) = match step.strip_suffix('+') {
                Some(name) => (name, true),
                None => (step, false),
            };
            let mut next: Vec<Seen> = Vec::new();
            let mut outside = false;
            if classes.is_empty() {
                classes = self.having(from, &[name], !base.starts_with('?'));
            }
            for class in classes {
                let found = match name.strip_prefix("SUPER::") {
                    Some(name) => self.above((from, package), name),
                    None => self.method(class, name),
                };
                let mut some = match found {
                    Some(sub) if given && sub.row[4] == 2 => vec![class],
                    Some(sub) => result(sub, &[class]).unwrap_or_else(|| {
                        outside = true;
                        Vec::new()
                    }),
                    None => Vec::new(),
                };
                // A constructor gives its class.
                if name == "new" && (some.is_empty() || some.contains(&class)) {
                    some = vec![class];
                }
                some.retain(|s| !next.iter().any(|n| n.1 == s.1));
                next.extend(some);
            }
            if outside && next.is_empty() {
                return None;
            }
            next.truncate(CLASSES);
            classes = next;
        }
        Some(classes)
    }

    /// The method that all classes have which know it.
    fn agreed(&self, classes: &[Seen<'a>], name: &str) -> Option<Sub<'a>> {
        let mut all = classes.iter().filter_map(|class| self.method(*class, name));
        let first = all.next()?;
        all.all(|sub| std::ptr::eq(sub.row, first.row))
            .then_some(first)
    }

    fn node(&self, file: usize, node: &Value) -> Option<&'a Value> {
        self.files[file].nodes.get(node.as_u64()? as usize)
    }

    pub fn resolve(&self, path: &str, site: &'a Value) -> Option<Hit<'a>> {
        let from = *self.at.get(path)?;
        let name = site["referenceName"].as_str()?;
        let own = &self.files[from].facts["packages"][number(&site["package"])]["name"];
        let package = own.as_str()?;
        let sub = match site["want"].as_str()? {
            "sub" => self.named(from, package, name, DEPTH)?,
            "import" => self.function(from, site["module"].as_str()?, name, DEPTH)?,
            "super" => self.above((from, package), name)?,
            "method" => {
                let value = &site["class"];
                let own = [(from, package)];
                let classes = match value.is_null() {
                    true => Vec::new(),
                    false => self.class(from, package, value, &own, DEPTH, &Cell::new(STEPS))?,
                };
                if classes.is_empty() {
                    // The next best is that only one class has such a method.
                    let base = value[0].as_str().unwrap_or_default();
                    if base.starts_with('?') && list(&value[1]).next().is_none() {
                        return None;
                    }
                    let sure = self.packages.contains_key(base);
                    self.agreed(&self.having(from, &[name], sure), name)?
                } else {
                    let below = || match classes[..] {
                        [class] if value[0] == "$" => self.beneath(class, name),
                        _ => None,
                    };
                    self.agreed(&classes, name).or_else(below)?
                }
            }
            "class" => {
                let places = self.places(from, name);
                let mut nodes = places.iter().map(|p| (p.0, &self.row(*p)["node"]));
                let node = nodes.find_map(|(file, node)| self.node(file, node))?;
                return Some(Hit::qualified(node));
            }
            want => {
                let found = match want {
                    "module" => self.module(from, name)?,
                    _ => self.file(from, site["path"].as_str()?)?,
                };
                let node = self.files[found].nodes.first();
                return node.filter(|_| found != from).map(Hit::qualified);
            }
        };
        self.node(sub.file, &sub.row[2]).map(Hit::qualified)
    }
}

#[cfg(test)]
mod tests;
