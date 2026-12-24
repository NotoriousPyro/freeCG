// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of the jars that a project can reach, in the form of the readers of sources.

use super::signature::{self, Generics, Type};
use super::Set;
use crate::resolve::jvm::{Builder, Facts, Member, Op, Parameter, Type as Declared};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Classes that one project may need.
const MAX_CLASSES: usize = 20_000;

/// How deep classes may be inside each other.
const MAX_NESTING: usize = 16;

/// What the code of a project names.
#[derive(Default)]
pub(crate) struct Wanted<'a> {
    /// Full names in imports and in code.
    pub paths: HashSet<&'a str>,
    /// Packages, and classes whose members an import opens.
    pub open: HashSet<&'a str>,
    /// Every name that the code has.
    pub names: HashSet<&'a str>,
}

/// Operators and conventions that code uses without their name.
const HIDDEN: [&str; 24] = [
    "get",
    "set",
    "invoke",
    "iterator",
    "next",
    "hasNext",
    "contains",
    "getValue",
    "setValue",
    "provideDelegate",
    "plus",
    "minus",
    "times",
    "div",
    "rem",
    "not",
    "unaryMinus",
    "inc",
    "dec",
    "rangeTo",
    "compareTo",
    "apply",
    "unapply",
    "update",
];

/// What a name stands for in a package.
#[derive(Clone, Copy)]
pub(crate) enum Sort {
    Type,
    Function,
}

/// Whether a package, with dots, has something already. That counts then.
type Known<'k> = &'k dyn Fn(&str, &str, Sort) -> bool;

struct Line<'a> {
    marks: &'a str,
    name: &'a str,
    signature: &'a str,
}

struct Class<'a> {
    marks: &'a str,
    name: &'a str,
    outer: Option<&'a str>,
    simple: &'a str,
    generics: Generics<'a>,
    supers: Vec<Type<'a>>,
    members: Vec<Line<'a>>,
}

fn parsed<'a>(text: &'a str) -> Option<Class<'a>> {
    let mut lines = text.lines();
    let head: Vec<_> = lines.next()?.split('\t').collect();
    let [marks, name, outer, simple, supers] = head[..] else {
        return None;
    };
    let (generics, supers) = signature::class(supers)?;
    let member = |line: &'a str| {
        let mut parts = line.split('\t');
        Some(Line {
            marks: parts.next()?,
            name: parts.next()?,
            signature: parts.next()?,
        })
    };
    Some(Class {
        marks: marks.strip_prefix('C')?,
        name,
        outer: Some(outer).filter(|o| *o != "-"),
        simple,
        generics,
        supers,
        members: lines.filter_map(member).collect(),
    })
}

/// The name that Kotlin gives to a getter.
fn property(name: &str) -> Option<String> {
    let rest = name.strip_prefix("get")?;
    let first = rest.chars().next().filter(|c| !c.is_lowercase())?;
    Some(format!(
        "{}{}",
        first.to_lowercase(),
        &rest[first.len_utf8()..]
    ))
}

impl Wanted<'_> {
    fn names(&self, name: &str) -> bool {
        self.names.contains(name)
            || HIDDEN.contains(&name)
            || name.starts_with("component")
            || property(name).is_some_and(|name| self.names.contains(name.as_str()))
    }
}

fn is_method(line: &Line<'_>) -> bool {
    line.marks.starts_with('m')
}

/// The members that the project can use. Of the abstract ones of an interface two are
/// enough to tell that no function fits it.
fn kept<'c, 'a>(class: &'c Class<'a>, wanted: &Wanted<'_>) -> Vec<&'c Line<'a>> {
    let mut open = HashSet::new();
    let interface = class.marks.starts_with('i');
    let keeps = |line: &&Line<'_>| {
        if line.name == "<init>" {
            return wanted.names.contains(class.simple);
        }
        let own = interface && line.marks.contains('a') && {
            let few = open.len() < 2 || open.contains(line.name);
            open.insert(line.name.to_owned());
            few
        };
        own || wanted.names(line.name)
    };
    let mut keeps = keeps;
    class.members.iter().filter(|line| keeps(line)).collect()
}

fn classes_of(ty: &Type<'_>, add: &mut impl FnMut(&str)) {
    match ty {
        Type::Array(element) => classes_of(element, add),
        Type::Class(name, arguments) => {
            add(name);
            arguments.iter().for_each(|a| classes_of(a, add));
        }
        _ => {}
    }
}

/// Packages that the tables of the JDK and the standard libraries stand for.
fn standard(name: &str) -> bool {
    name.starts_with("java/")
        || name.starts_with("kotlin/")
        || name.starts_with("scala/") && {
            let below = &name["scala/".len()..];
            !below.starts_with("xml/") && !below.starts_with("util/parsing/")
        }
}

struct Queue<'k> {
    known: Known<'k>,
    seen: HashSet<String>,
    open: Vec<String>,
}

impl Queue<'_> {
    fn add(&mut self, set: &Set, name: &str) {
        if self.seen.len() < MAX_CLASSES
            && !self.seen.contains(name)
            && !standard(name)
            && set.class(name).is_some()
            && !self.has(name)
        {
            self.seen.insert(name.to_owned());
            self.open.push(name.to_owned());
        }
    }

    fn has(&self, name: &str) -> bool {
        let (package, name) = name.rsplit_once('/').unwrap_or(("", name));
        let outer = name.split('$').next().unwrap_or(name);
        (self.known)(&package.replace('/', "."), outer, Sort::Type)
    }

    /// The class of a name with dots, and those around it.
    fn path(&mut self, set: &Set, path: &str) -> bool {
        let parts: Vec<_> = path.split('.').collect();
        for at in (0..parts.len()).rev() {
            let mut name = parts[..=at].join("/");
            if set.class(&name).is_none() {
                continue;
            }
            self.add(set, &name);
            for part in &parts[at + 1..] {
                name = format!("{name}${part}");
                self.add(set, &name);
            }
            return true;
        }
        false
    }
}

/// Facts of what the project can reach in the jars, one for each package and language.
pub(crate) fn reach(
    set: &Set,
    wanted: &Wanted<'_>,
    known: Known<'_>,
) -> Vec<(&'static str, Facts)> {
    let mut queue = Queue {
        known,
        seen: HashSet::new(),
        open: Vec::new(),
    };
    let mut paths: Vec<_> = wanted.paths.iter().collect();
    paths.sort_unstable();
    for path in paths {
        // A function of a Kotlin file has no class in its path.
        if !queue.path(set, path) {
            if let Some((package, name)) = path.rsplit_once('.') {
                for (_, files) in set.package(&package.replace('.', "/")) {
                    for file in files {
                        let text = set.class(file).unwrap_or_default();
                        let own = |line: &str| {
                            let own = line.split('\t').nth(1).unwrap_or_default();
                            own == name || property(own).is_some_and(|own| own == name)
                        };
                        if text.lines().skip(1).any(own) {
                            queue.add(set, file);
                        }
                    }
                }
            }
        }
    }
    let mut open: Vec<_> = wanted.open.iter().collect();
    open.sort_unstable();
    for path in open {
        queue.path(set, path);
        for (classes, files) in set.package(&path.replace('.', "/")) {
            let simple = |name: &&String| {
                let simple = name.rsplit('/').next().unwrap_or_default();
                wanted.names.contains(simple)
            };
            classes
                .iter()
                .filter(simple)
                .chain(files)
                .for_each(|name| queue.add(set, name));
        }
    }
    let mut all = BTreeMap::new();
    while let Some(name) = queue.open.pop() {
        let Some(class) = set.class(&name).and_then(parsed) else {
            continue;
        };
        let mut add = |name: &str| queue.add(set, name);
        class.outer.into_iter().for_each(&mut add);
        let bounds = |generics: &Generics<'_>, add: &mut dyn FnMut(&str)| {
            for ty in generics.iter().flat_map(|g| &g.1) {
                classes_of(ty, &mut |name| add(name));
            }
        };
        bounds(&class.generics, &mut add);
        class.supers.iter().for_each(|ty| classes_of(ty, &mut add));
        for line in kept(&class, wanted) {
            if is_method(line) {
                if let Some(method) = signature::method(line.signature) {
                    bounds(&method.generics, &mut add);
                    let types = method.parameters.iter().chain([&method.result]);
                    types.for_each(|ty| classes_of(ty, &mut add));
                }
            } else if let Some(ty) = signature::field(line.signature) {
                classes_of(&ty, &mut add);
            }
        }
        all.insert(name, class);
    }
    written(&all, wanted, set, known)
}

/// The classes of one package and language on their way into facts.
struct Writer<'s> {
    set: &'s Set,
    b: Builder<'static>,
    /// Number and scope of the body.
    done: HashMap<String, (usize, usize)>,
}

fn written(
    all: &BTreeMap<String, Class<'_>>,
    wanted: &Wanted<'_>,
    set: &Set,
    known: Known<'_>,
) -> Vec<(&'static str, Facts)> {
    let mut packages: BTreeMap<(&str, bool), Vec<&Class<'_>>> = BTreeMap::new();
    for class in all.values() {
        let package = class.name.rsplit_once('/').map_or("", |n| n.0);
        let own = packages.entry((package, false)).or_default();
        own.push(class);
        if class.marks.contains('f') {
            packages.entry((package, true)).or_default().push(class);
        }
    }
    let each = packages.into_iter().map(|((package, functions), classes)| {
        let mut writer = Writer {
            set,
            b: Builder::new(""),
            done: HashMap::new(),
        };
        let package = package.replace('/', ".");
        writer.b.facts.scopes[0].package = Some(package.clone());
        if functions {
            let known = |name: &str| known(&package, name, Sort::Function);
            for class in classes {
                writer.functions(class, wanted, &known);
            }
            return ("kotlin", writer.b.facts);
        }
        for class in classes {
            writer.class(class, all, wanted, 0);
        }
        ("java", writer.b.facts)
    });
    each.collect()
}

impl Writer<'_> {
    /// Name with dots. A `$` can be a part of a name.
    fn dotted(&self, name: &str) -> String {
        let mut parts = Vec::new();
        let mut at = name;
        while let Some(text) = self.set.class(at) {
            let mut head = text.lines().next().unwrap_or_default().split('\t').skip(2);
            match (head.next(), head.next()) {
                (Some(outer), Some(simple)) if outer != "-" && parts.len() < MAX_NESTING => {
                    parts.push(simple);
                    at = outer;
                }
                _ => break,
            }
        }
        let mut found = match parts.is_empty() {
            true => at.replace(['/', '$'], "."),
            false => at.replace('/', "."),
        };
        for part in parts.iter().rev() {
            found = format!("{found}.{part}");
        }
        found
    }

    fn ty(&mut self, ty: &Type<'_>) -> usize {
        match ty {
            Type::Any => 0,
            Type::Primitive(name) => self.b.row(Op::Primitive, name, vec![]),
            Type::Array(element) => {
                let element = self.ty(element);
                self.b.row(Op::Array, "", vec![element])
            }
            Type::Variable(name) => self.b.row(Op::Type, name, vec![self.b.scope]),
            Type::Class(name, arguments) => {
                let mut rows: Vec<_> = arguments.iter().map(|a| self.ty(a)).collect();
                if name.starts_with("kotlin/jvm/functions/Function") {
                    if let Some(result) = rows.pop() {
                        let mut at = vec![0, result];
                        at.append(&mut rows);
                        return self.b.row(Op::Function, "", at);
                    }
                }
                let name = self.dotted(name);
                self.b.named(&name, rows)
            }
        }
    }

    fn generics(&mut self, generics: &Generics<'_>) {
        let scope = self.b.scope;
        for (name, _) in generics {
            let own = &mut self.b.facts.scopes[scope].generics;
            own.push(((*name).to_owned(), vec![]));
        }
        for (at, (_, bounds)) in generics.iter().enumerate() {
            let rows = bounds.iter().map(|ty| self.ty(ty)).collect();
            self.b.facts.scopes[scope].generics[at].1 = rows;
        }
    }

    fn class(
        &mut self,
        class: &Class<'_>,
        all: &BTreeMap<String, Class<'_>>,
        wanted: &Wanted<'_>,
        depth: usize,
    ) -> Option<usize> {
        if let Some((_, body)) = self.done.get(class.name) {
            return Some(*body);
        }
        let around = match class.outer {
            Some(outer) if depth < MAX_NESTING => {
                self.class(all.get(outer)?, all, wanted, depth + 1)?
            }
            Some(_) => return None,
            None => 0,
        };
        self.b.scope = around;
        let header = self.b.open();
        self.b.scope = header;
        self.generics(&class.generics);
        let supers = class.supers.iter().map(|ty| self.ty(ty)).collect();
        self.b.scope = around;
        let own = format!("L{};", class.name);
        let holds = |name: &str| {
            let mut members = class.members.iter();
            members.any(|m| m.name == name && m.marks.starts_with("vs") && m.signature == own)
        };
        let kotlin = class.marks.contains('k');
        let kind = match class.marks.as_bytes().first() {
            Some(b'i') => "interface",
            Some(b'a') => "annotation",
            Some(b'e') => "enum",
            _ if kotlin && holds("INSTANCE") => "object",
            _ => "class",
        };
        let mut marks = Vec::new();
        if class.outer.is_none() || class.marks.contains('s') || kind != "class" {
            marks.push("static".to_owned());
        }
        if kotlin && class.simple == "Companion" {
            marks.push("companion".to_owned());
        }
        let ty = Declared {
            name: class.simple.to_owned(),
            kind: kind.to_owned(),
            supers,
            marks,
            ..Declared::default()
        };
        let (number, body) = self.b.define(ty, header);
        self.done.insert(class.name.to_owned(), (number, body));
        self.b.scope = body;
        for line in kept(class, wanted) {
            if let Some(member) = self.member(class, line) {
                self.b.declare(member, Some(number));
            }
        }
        self.b.scope = 0;
        Some(body)
    }

    fn member(&mut self, class: &Class<'_>, line: &Line<'_>) -> Option<Member> {
        let mut marks = Vec::new();
        for (sign, word) in [('s', "static"), ('a', "abstract"), ('v', "variadic")] {
            if line.marks[1..].contains(sign) {
                marks.push(word.to_owned());
            }
        }
        if !is_method(line) {
            let result = self.ty(&signature::field(line.signature)?);
            return Some(Member {
                name: line.name.to_owned(),
                kind: "field".into(),
                scope: self.b.scope,
                result,
                marks,
                ..Member::default()
            });
        }
        let method = signature::method(line.signature)?;
        let outer = self.b.scope;
        self.b.scope = self.b.open();
        let scope = self.b.scope;
        self.generics(&method.generics);
        let new = line.name == "<init>";
        let mut types = method.parameters.iter();
        // Without a signature, the constructor of an inner class starts with the outer one.
        if new && !class.marks.contains('s') && line.signature.starts_with('(') {
            if let (Some(outer), Some(Type::Class(first, _))) = (class.outer, types.clone().next())
            {
                if first == outer {
                    types.next();
                }
            }
        }
        let mut parameters = Vec::new();
        for ty in types {
            parameters.push(Parameter {
                name: String::new(),
                ty: self.ty(ty),
                optional: line.marks.contains('o'),
            });
        }
        let mut result = self.ty(&method.result);
        self.b.scope = outer;
        if new {
            result = 0;
        }
        Some(Member {
            name: if new { class.simple } else { line.name }.to_owned(),
            kind: if new { "new" } else { "method" }.into(),
            scope,
            parameters,
            result,
            marks,
            ..Member::default()
        })
    }

    /// Functions and properties of a Kotlin file. A getter stands for its property.
    fn functions(&mut self, class: &Class<'_>, wanted: &Wanted<'_>, known: &dyn Fn(&str) -> bool) {
        self.b.scope = 0;
        for line in kept(class, wanted) {
            if !is_method(line) || !line.marks[1..].contains('s') || known(line.name) {
                continue;
            }
            let Some(mut member) = self.member(class, line) else {
                continue;
            };
            member.marks.retain(|m| m != "static");
            if line.marks.contains('x') && !member.parameters.is_empty() {
                member.receiver = member.parameters.remove(0).ty;
            }
            if let (Some(name), true) = (property(line.name), member.parameters.is_empty()) {
                if known(&name) {
                    continue;
                }
                let field = Member {
                    name,
                    kind: "field".into(),
                    ..member.clone()
                };
                self.b.declare(field, None);
            }
            self.b.declare(member, None);
        }
    }
}
