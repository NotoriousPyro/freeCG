// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types of the rows that `reader` wrote, against the files of one snapshot.
//!
//! It follows declarations, generics, overloads and the types that calls expect of their
//! arguments. It is no type checker: what it cannot read is unknown, and an unknown part
//! that could change the result leaves the member without a target.
use super::super::{
    forward::{self, Want},
    methods::Shapes,
    Imported,
};
use super::reader::{self, ACCESSOR, BODY, METHOD, OPTIONAL, REST, STATIC};
use crate::files::FastMap;
use crate::value::{
    flat::{Cell, Cells, Flat},
    Value,
};
use std::rc::Rc;
use std::sync::LazyLock;

const MAX_DEPTH: usize = 56;
/// Steps for one site.
const MAX_STEPS: usize = 6000;
/// Results that are kept for later sites of a file.
const MAX_KEPT: usize = 20_000;
const MAX_ARMS: usize = 80;

/// Declarations of the language and of React, as far as types follow from them.
static LIB: LazyLock<Option<Flat>> = LazyLock::new(|| {
    let read = reader::read("typescript", include_str!("lib.d.ts"), &|_| false);
    Flat::read(&read?.facts.encode())
});

/// A file with what `reader` wrote about it.
#[derive(Clone, Copy)]
struct File<'a> {
    value: &'a Value,
    script: &'a Flat,
}

impl<'a> File<'a> {
    fn facts(self, key: &str) -> Cell<'a> {
        self.script.root().key(key)
    }

    fn is(self, other: Self) -> bool {
        std::ptr::eq(self.value, other.value)
    }
}

fn lib<'a>() -> File<'a> {
    static NONE: Value = Value::Null;
    File {
        value: &NONE,
        script: LIB.as_ref().unwrap_or(Flat::none()),
    }
}

fn is_lib(file: File<'_>) -> bool {
    file.is(lib())
}

/// A type argument.
#[derive(Clone)]
enum Slot<'a> {
    Known(Ty<'a>),
    Unknown,
    /// Not given, so that its constraint counts.
    Open,
}

struct Frame<'a> {
    names: Vec<(&'a str, Slot<'a>)>,
    parent: Env<'a>,
}
type Env<'a> = Option<Rc<Frame<'a>>>;

fn extend<'a>(parent: &Env<'a>, names: Vec<(&'a str, Slot<'a>)>) -> Env<'a> {
    if names.is_empty() {
        return parent.clone();
    }
    Some(Rc::new(Frame {
        names,
        parent: parent.clone(),
    }))
}

fn slot<'e, 'a>(mut env: &'e Env<'a>, name: &str) -> Option<&'e Slot<'a>> {
    while let Some(frame) = env {
        if let Some((_, slot)) = frame.names.iter().find(|(n, _)| *n == name) {
            return Some(slot);
        }
        env = &frame.parent;
    }
    None
}

/// A class or interface with its type arguments.
#[derive(Clone)]
struct Decl<'a> {
    file: File<'a>,
    key: &'a str,
    decl: Cell<'a>,
    env: Env<'a>,
}

/// The cells of a row.
#[derive(Clone, Copy)]
struct Row<'a>(Cells<'a>);

impl<'a> Row<'a> {
    fn at(self, cell: usize) -> Cell<'a> {
        self.0.at(cell)
    }
}

/// A row that is read when a member or result is needed.
#[derive(Clone)]
struct At<'a> {
    file: File<'a>,
    row: Row<'a>,
    env: Env<'a>,
}

#[derive(Clone)]
enum Ty<'a> {
    Null,
    Prim(&'a str),
    Str(&'a str),
    Inst(Decl<'a>),
    Class(Decl<'a>),
    Enum(Cell<'a>),
    /// A function, object, tuple or array literal.
    Row(At<'a>),
    /// Declarations of one function.
    Functions(File<'a>, Rc<Vec<&'a str>>),
    Methods(Rc<Vec<At<'a>>>),
    Module(File<'a>),
    Space(File<'a>, Cell<'a>),
    Union(Rc<Vec<Option<Ty<'a>>>>),
    Both(Rc<Vec<Option<Ty<'a>>>>),
    /// A type parameter that a call has to infer.
    Var(usize),
}

/// A declared member, or a value with the place of its declaration.
#[derive(Clone)]
struct Found<'a> {
    file: File<'a>,
    items: Vec<Cell<'a>>,
    env: Env<'a>,
    ty: Option<Ty<'a>>,
    key: Option<&'a str>,
}

/// Line and name of a declaration in a file.
type Place<'a> = (File<'a>, u64, &'a str);

struct Signature<'a> {
    at: At<'a>,
    line: u64,
}

/// A signature that can accept a call, with its type arguments.
#[derive(Clone)]
struct Choice<'a> {
    at: At<'a>,
    line: u64,
    /// Whether every argument fits.
    certain: bool,
    /// Type parameters that no argument has decided.
    open: Vec<&'a str>,
}

#[derive(Clone, Copy, PartialEq)]
enum Fits {
    Yes,
    No,
    Maybe,
}

type Key = (*const Value, usize);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Open<'a> {
    Row(Key),
    Call(Key),
    Name(*const Value, &'a str, bool),
}

#[derive(Default)]
pub struct Memo<'a> {
    /// Whose sites are being read.
    file: Option<*const Value>,
    rows: FastMap<Key, Option<Ty<'a>>>,
    calls: FastMap<Key, Option<Rc<Vec<Choice<'a>>>>>,
    names: FastMap<(*const Value, &'a str, bool), Option<Ty<'a>>>,
    nodes: FastMap<(*const Value, u64, &'a str), Option<&'a Value>>,
    /// What is being read, by its order. Its result is not known yet.
    open: FastMap<Open<'a>, usize>,
    /// The first open part that a result so far has met.
    met: Option<usize>,
    steps: usize,
    vars: usize,
}

impl<'a> Memo<'a> {
    fn len(&self) -> usize {
        self.rows.len() + self.calls.len() + self.names.len() + self.nodes.len()
    }

    /// Begin to read a part, unless a part that needs it is itself being read.
    fn enter(&mut self, part: Open<'a>) -> Option<usize> {
        if let Some(order) = self.open.get(&part) {
            self.met = Some(self.met.map_or(*order, |met| met.min(*order)));
            return None;
        }
        self.open.insert(part, self.open.len());
        Some(self.open.len() - 1)
    }

    /// Whether the result holds in general. It does not if it met an outer open part.
    fn leave(&mut self, part: Open<'a>, order: usize, depth: usize) -> bool {
        self.open.remove(&part);
        if self.met.is_some_and(|met| met >= order) {
            self.met = None;
        }
        self.met.is_none() && self.steps <= MAX_STEPS && depth + 8 <= MAX_DEPTH
    }
}

fn number(value: Cell<'_>) -> usize {
    value.as_u64().unwrap_or(0) as usize
}

fn flags(item: Cell<'_>) -> u64 {
    item.at(2).as_u64().unwrap_or(0)
}

/// Name and line of a declaration.
fn split(key: &str) -> (&str, u64) {
    let (name, line) = key.rsplit_once('@').unwrap_or((key, "0"));
    (name, line.parse().unwrap_or(0))
}

fn same_env(a: &Env<'_>, b: &Env<'_>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Rc::ptr_eq(a, b),
        _ => false,
    }
}

fn same(a: &Ty<'_>, b: &Ty<'_>) -> bool {
    match (a, b) {
        (Ty::Null, Ty::Null) => true,
        (Ty::Prim(a), Ty::Prim(b)) | (Ty::Str(a), Ty::Str(b)) => a == b,
        (Ty::Inst(a), Ty::Inst(b)) | (Ty::Class(a), Ty::Class(b)) => {
            a.decl.same(b.decl) && (a.decl.at(1).list().is_empty() || same_env(&a.env, &b.env))
        }
        (Ty::Enum(a), Ty::Enum(b)) => a.same(*b),
        (Ty::Module(a), Ty::Module(b)) => a.is(*b),
        (Ty::Row(a), Ty::Row(b)) => a.row.0.same(b.row.0) && same_env(&a.env, &b.env),
        (Ty::Var(a), Ty::Var(b)) => a == b,
        (Ty::Functions(f, a), Ty::Functions(g, b)) => f.is(*g) && a == b,
        _ => false,
    }
}

fn union<'a>(items: impl IntoIterator<Item = Option<Ty<'a>>>) -> Option<Ty<'a>> {
    let mut arms: Vec<Option<Ty<'a>>> = Vec::new();
    let mut add = |item: Option<Ty<'a>>| {
        let known = arms.iter().any(|arm| match (arm, &item) {
            (Some(a), Some(b)) => same(a, b),
            (None, None) => true,
            _ => false,
        });
        if !known {
            arms.push(item);
        }
    };
    for item in items {
        match item {
            Some(Ty::Union(inner)) => inner.iter().cloned().for_each(&mut add),
            item => add(item),
        }
    }
    match arms.len() {
        0 => Some(Ty::Null),
        1 => arms.pop().flatten(),
        len if len > MAX_ARMS => None,
        _ => Some(Ty::Union(Rc::new(arms))),
    }
}

fn arms<'a>(ty: &Ty<'a>) -> Vec<Option<Ty<'a>>> {
    match ty {
        Ty::Union(arms) => arms.to_vec(),
        ty => vec![Some(ty.clone())],
    }
}

/// Without null and undefined.
fn some<'a>(ty: Ty<'a>) -> Option<Ty<'a>> {
    match &ty {
        Ty::Null => None,
        Ty::Union(arms) if arms.iter().any(|a| matches!(a, Some(Ty::Null))) => union(
            arms.iter()
                .filter(|a| !matches!(a, Some(Ty::Null)))
                .cloned(),
        ),
        _ => Some(ty),
    }
}

impl<'a> Decl<'a> {
    fn kind(&self) -> &'a str {
        self.decl.at(0).as_str().unwrap_or("")
    }
    fn is(&self, other: &Decl<'_>) -> bool {
        self.decl.same(other.decl)
    }
    /// Whether this is a declaration of the language with this name.
    fn standard(&self, name: &str) -> bool {
        is_lib(self.file) && split(self.key).0 == name
    }
    fn args(&self) -> impl Iterator<Item = (&'a str, Option<Slot<'a>>)> + '_ {
        self.decl.at(1).list().iter().filter_map(|g| {
            let name = g.at(0).as_str()?;
            Some((name, slot(&self.env, name).cloned()))
        })
    }
}

impl<'a> Shapes<'_, 'a> {
    fn of(&self, value: &'a Value) -> File<'a> {
        File {
            value,
            script: self.files.script(value).unwrap_or(Flat::none()),
        }
    }

    fn module_of(&self, file: File<'a>, spec: &str) -> Option<File<'a>> {
        self.module(file.value, spec).map(|module| self.of(module))
    }

    fn block_of(&self, spec: &str) -> Option<(File<'a>, u64)> {
        self.block(spec).map(|(file, start)| (self.of(file), start))
    }

    fn lang_of(&self, file: File<'a>) -> Option<&'a str> {
        self.lang(file.value)
    }

    fn found(
        &self,
        module: File<'a>,
        name: &str,
        language: &str,
        want: Want,
    ) -> Option<(File<'a>, &'a Value)> {
        forward::find(self.files, module.value, name, language, want)
            .map(|(owner, node)| (self.of(owner), node))
    }

    fn behind(
        &self,
        module: File<'a>,
        name: &'a str,
        language: &str,
    ) -> Option<(File<'a>, &'a str)> {
        forward::space(self.files, module.value, name, language)
            .map(|(owner, name)| (self.of(owner), name))
    }

    fn row(&self, file: File<'a>, at: usize) -> Row<'a> {
        Row(file.facts("cells").list().counted(at))
    }

    /// The declaration that a member call or read means.
    pub(in super::super) fn checked(&mut self, file: &'a Value, row: usize) -> Option<&'a Value> {
        let file = self.of(file);
        // What one file needs is seldom what the next one needs. Known results save steps,
        // so those of another file could decide what is found here.
        let own = std::ptr::from_ref(file.value);
        if self.memo.file != Some(own) || self.memo.len() > MAX_KEPT {
            self.memo = Memo {
                file: Some(own),
                ..Memo::default()
            };
        }
        self.memo.steps = 0;
        self.memo.met = None;
        let site = self.row(file, row);
        let (member, call) = match site.at(0).as_str()? {
            "xp" => return self.listed(file, site),
            "m" => (site, None),
            "()" | "nw" => (self.row(file, number(site.at(1))), Some(row)),
            _ => return None,
        };
        if member.at(0) != "m" {
            return None;
        }
        let name = member.at(2).as_str()?;
        let object = self.ty(file, number(member.at(1)), &None, 0)?;
        let found = self.members(&object, name, 0)?;
        let place = self.place(file, &found, name, call)?;
        self.declaration(place)
    }

    /// What a name in `export { name }` or `export { name } from 'module'` means.
    fn listed(&mut self, file: File<'a>, site: Row<'a>) -> Option<&'a Value> {
        let name = site.at(1).as_str()?;
        let files = self.files;
        let (module, name) = match site.at(2).as_str() {
            Some(spec) => (self.module_of(file, spec)?, name),
            None => {
                if let Some(key) = self.top(file, name).first() {
                    let (name, line) = split(key);
                    return self.declaration((file, line, name));
                }
                let (import, original, mode) =
                    files.outline(file.value).bound(file.value, name).next()?;
                let name = match Imported::new(original, mode) {
                    Imported::Named(name) => name,
                    Imported::Default => "default",
                    Imported::Namespace => return None,
                };
                (self.module_of(file, import["name"].as_str()?)?, name)
            }
        };
        let language = self.lang_of(module)?;
        self.found(module, name, language, Want::Any)
            .map(|(_, node)| node)
    }

    /// Where the member is declared. With overloads the call decides.
    fn place(
        &mut self,
        file: File<'a>,
        found: &[Found<'a>],
        name: &'a str,
        call: Option<usize>,
    ) -> Option<Place<'a>> {
        // The compiler names the members of all alternatives.
        let first = found
            .iter()
            .find(|f| !f.items.is_empty() || f.key.is_some())?;
        if is_lib(first.file) {
            return None;
        }
        if let Some(key) = first.key {
            let (name, line) = split(key);
            if let Some(Ty::Functions(_, keys)) = &first.ty {
                if keys.len() > 1 {
                    let line = self.chosen(file, call?)?;
                    return Some((first.file, line, name));
                }
            }
            return Some((first.file, line, name));
        }
        let open: Vec<_> = self.visible(&first.items);
        let line = |item: Cell<'a>| item.at(3).as_u64();
        match open[..] {
            [] => None,
            [one] => Some((first.file, line(one)?, name)),
            [one, ..] if flags(one) & ACCESSOR != 0 => Some((first.file, line(one)?, name)),
            [one, ..] => match call {
                Some(call) => Some((first.file, self.chosen(file, call)?, name)),
                None => Some((first.file, line(one)?, name)),
            },
        }
    }

    /// Overloads without their implementation.
    fn visible(&self, items: &[Cell<'a>]) -> Vec<Cell<'a>> {
        let open: Vec<_> = items
            .iter()
            .copied()
            .filter(|i| flags(*i) & BODY == 0)
            .collect();
        if open.is_empty() || flags(open[0]) & METHOD == 0 {
            return items.to_vec();
        }
        open
    }

    /// Line of the only signature that a call can mean.
    fn chosen(&mut self, file: File<'a>, call: usize) -> Option<u64> {
        let choices = self.choices(file, call, &None, 0)?;
        let first = choices.first()?;
        (first.certain || choices.iter().all(|c| c.line == first.line)).then_some(first.line)
    }

    fn declaration(&mut self, (file, line, name): Place<'a>) -> Option<&'a Value> {
        let key = (std::ptr::from_ref(file.value), line, name);
        if let Some(found) = self.memo.nodes.get(&key) {
            return *found;
        }
        let path = self.path(file)?;
        let found = self.names.within(name, path).iter().copied().find(|n| {
            n["startLine"].as_u64() == Some(line) && n["filePath"] == path && n["kind"] != "import"
        });
        self.memo.nodes.insert(key, found);
        found
    }

    fn path(&self, file: File<'a>) -> Option<&'a str> {
        if is_lib(file) {
            return None;
        }
        self.file_node(file.value)?["filePath"].as_str()
    }

    // Names

    fn decl(&self, file: File<'a>, key: &str) -> Option<(&'a str, Cell<'a>)> {
        file.facts("decls").entry(key)
    }

    /// Keys of the declarations with a name at the top of a file.
    fn top(&self, file: File<'a>, name: &str) -> Vec<&'a str> {
        let keys = file.facts("top").key(name).list();
        keys.iter().filter_map(Cell::as_str).collect()
    }

    fn of_keys(
        &mut self,
        file: File<'a>,
        keys: &[&'a str],
        ty: bool,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let decls: Vec<_> = keys.iter().filter_map(|key| self.decl(file, key)).collect();
        fn kind<'a>(d: Cell<'a>) -> &'a str {
            d.at(0).as_str().unwrap_or("")
        }
        let find = |kinds: &[&str]| {
            decls
                .iter()
                .find(|(_, d)| kinds.contains(&kind(*d)))
                .copied()
        };
        let of = |key, decl| Decl {
            file,
            key,
            decl,
            env: None,
        };
        if ty {
            let (key, decl) = find(&["c", "i", "t", "e"])?;
            return match kind(decl) {
                "e" => Some(Ty::Enum(decl)),
                _ => Some(Ty::Inst(of(key, decl))),
            };
        }
        let functions: Vec<_> = decls
            .iter()
            .filter(|(_, d)| kind(*d) == "f")
            .map(|(k, _)| *k)
            .collect();
        if !functions.is_empty() {
            return Some(Ty::Functions(file, Rc::new(functions)));
        }
        let (key, decl) = find(&["c", "v", "e", "s", "im"])?;
        match kind(decl) {
            "c" => Some(Ty::Class(of(key, decl))),
            "v" => self.ty(file, number(decl.at(1)), &None, depth + 1),
            "e" => Some(Ty::Enum(decl)),
            "im" => Some(Ty::Module(self.module_of(file, decl.at(1).as_str()?)?)),
            _ => Some(Ty::Space(file, decl)),
        }
    }

    /// The type or value behind a name of a file. An alias stays a declaration.
    fn global(&mut self, file: File<'a>, name: &'a str, ty: bool, depth: usize) -> Option<Ty<'a>> {
        let key = (std::ptr::from_ref(file.value), name, ty);
        if let Some(found) = self.memo.names.get(&key) {
            return found.clone();
        }
        let part = Open::Name(key.0, name, ty);
        let order = self.memo.enter(part)?;
        let found = self.global_inner(file, name, ty, depth);
        if self.memo.leave(part, order, depth) {
            self.memo.names.insert(key, found.clone());
        }
        found
    }

    fn global_inner(
        &mut self,
        file: File<'a>,
        name: &'a str,
        ty: bool,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let own = self.top(file, name);
        if !own.is_empty() {
            if let Some(found) = self.of_keys(file, &own, ty, depth) {
                return Some(found);
            }
        }
        if is_lib(file) {
            return None;
        }
        let files = self.files;
        let mut bound = files.outline(file.value).bound(file.value, name);
        let Some((import, original, mode)) = bound.next() else {
            if !own.is_empty() {
                return None;
            }
            let keys = self.top(lib(), name);
            return self.of_keys(lib(), &keys, ty, depth);
        };
        let spec = import["name"].as_str()?;
        let binding = Imported::new(original, mode);
        if let Some((owner, start)) = self.block_of(spec) {
            let (_, decl) = self.decl(owner, &format!("{spec}@{start}"))?;
            return match binding {
                Imported::Namespace => Some(Ty::Space(owner, decl)),
                Imported::Named(name) => self.inside(owner, decl, name, ty, depth),
                Imported::Default => self.inside(owner, decl, "default", ty, depth),
            };
        }
        let Some(module) = self.module_of(file, spec) else {
            let key = *self.top(lib(), spec).first()?;
            let (_, decl) = self.decl(lib(), key)?;
            return match binding {
                Imported::Named(name) => self.inside(lib(), decl, name, ty, depth),
                _ => Some(Ty::Space(lib(), decl)),
            };
        };
        match binding {
            Imported::Named(original) => self.export(module, original, ty, depth),
            Imported::Default => self.export(module, "default", ty, depth),
            Imported::Namespace => Some(Ty::Module(module)),
        }
    }

    /// A declaration in a namespace.
    fn inside(
        &mut self,
        file: File<'a>,
        space: Cell<'a>,
        name: &str,
        ty: bool,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let keys: Vec<_> = space
            .at(1)
            .key(name)
            .list()
            .iter()
            .filter_map(Cell::as_str)
            .collect();
        self.of_keys(file, &keys, ty, depth)
    }

    fn export(
        &mut self,
        module: File<'a>,
        name: &'a str,
        ty: bool,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let language = self.lang_of(module)?;
        let mut wants = vec![Want::Any];
        wants.insert(0, if ty { Want::Type } else { Want::Value });
        for want in wants {
            if let Some((owner, node)) = self.found(module, name, language, want) {
                let keys = self.top(owner, node["name"].as_str()?);
                if let Some(found) = self.of_keys(owner, &keys, ty, depth) {
                    return Some(found);
                }
            }
        }
        if name == "default" {
            let keys = self.top(module, name);
            return self.of_keys(module, &keys, ty, depth);
        }
        let space = self.behind(module, name, language);
        // The index can lack a declaration next to code that its parser cannot read.
        let (owner, name) = space.unwrap_or((module, name));
        let keys = self.top(owner, name);
        if keys.is_empty() && space.is_some() && !ty {
            return self.global(owner, name, false, depth);
        }
        self.of_keys(owner, &keys, ty, depth)
    }

    /// The namespace behind a name, also if a value has the same name.
    fn space(&mut self, file: File<'a>, name: &'a str, depth: usize) -> Option<Ty<'a>> {
        let spaces = |this: &Self, file: File<'a>, keys: Vec<&'a str>| {
            let mut decls = keys.into_iter().filter_map(|k| this.decl(file, k));
            decls
                .find(|(_, d)| d.at(0) == "s")
                .map(|(_, d)| Ty::Space(file, d))
        };
        let own = self.top(file, name);
        if let Some(found) = spaces(self, file, own) {
            return Some(found);
        }
        if !is_lib(file) {
            let files = self.files;
            let mut bound = files.outline(file.value).bound(file.value, name);
            if let Some((import, original, mode)) = bound.next() {
                if let Imported::Named(original) = Imported::new(original, mode) {
                    let module = self.module_of(file, import["name"].as_str()?)?;
                    let language = self.lang_of(module)?;
                    if let Some((owner, name)) = self.behind(module, original, language) {
                        let keys = self.top(owner, name);
                        if let Some(found) = spaces(self, owner, keys) {
                            return Some(found);
                        }
                        let found = self.global(owner, name, false, depth);
                        return found.filter(|f| matches!(f, Ty::Module(_) | Ty::Space(..)));
                    }
                    return None;
                }
            }
        }
        match self.global(file, name, false, depth)? {
            found @ (Ty::Module(_) | Ty::Space(..)) => Some(found),
            _ => None,
        }
    }

    // Types

    fn standard(&mut self, name: &'a str, args: Vec<Option<Ty<'a>>>) -> Option<Ty<'a>> {
        let key = *self.top(lib(), name).first()?;
        let (key, decl) = self.decl(lib(), key)?;
        let args = args
            .into_iter()
            .map(|a| a.map_or(Slot::Unknown, Slot::Known));
        let names = decl.at(1).list().iter().filter_map(|g| g.at(0).as_str());
        Some(Ty::Inst(Decl {
            file: lib(),
            key,
            decl,
            env: extend(&None, names.zip(args).collect()),
        }))
    }

    /// Give the type parameters of a declaration their arguments.
    fn bind(
        &mut self,
        generics: Cell<'a>,
        args: Vec<Option<Ty<'a>>>,
        file: File<'a>,
        env: &Env<'a>,
        depth: usize,
    ) -> Env<'a> {
        let mut names = Vec::new();
        for (at, generic) in generics.list().iter().enumerate() {
            let Some(name) = generic.at(0).as_str() else {
                continue;
            };
            let slot = match args.get(at) {
                Some(Some(ty)) => Slot::Known(ty.clone()),
                Some(None) => Slot::Unknown,
                None if number(generic.at(2)) != 0 && !args.is_empty() => {
                    let own = extend(env, names.clone());
                    self.ty(file, number(generic.at(2)), &own, depth + 1)
                        .map_or(Slot::Unknown, Slot::Known)
                }
                None => Slot::Open,
            };
            names.push((name, slot));
        }
        extend(env, names)
    }

    fn ty(&mut self, file: File<'a>, row: usize, env: &Env<'a>, depth: usize) -> Option<Ty<'a>> {
        self.memo.steps += 1;
        if row == 0 || depth > MAX_DEPTH || self.memo.steps > MAX_STEPS {
            return None;
        }
        let key = (std::ptr::from_ref(file.value), row);
        let mut order = None;
        if env.is_none() {
            if let Some(found) = self.memo.rows.get(&key) {
                return found.clone();
            }
            // A value that depends on itself has no other evidence.
            order = Some(self.memo.enter(Open::Row(key))?);
        }
        let found = self.ty_inner(file, row, env, depth + 1);
        if order.is_some_and(|order| self.memo.leave(Open::Row(key), order, depth)) {
            self.memo.rows.insert(key, found.clone());
        }
        found
    }

    fn all(
        &mut self,
        file: File<'a>,
        rows: Cell<'a>,
        env: &Env<'a>,
        depth: usize,
    ) -> Vec<Option<Ty<'a>>> {
        rows.list()
            .iter()
            .map(|r| self.ty(file, number(r), env, depth))
            .collect()
    }

    fn ty_inner(
        &mut self,
        file: File<'a>,
        at: usize,
        env: &Env<'a>,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let row = self.row(file, at);
        let of = number(row.at(1));
        let here = || At {
            file,
            row,
            env: env.clone(),
        };
        match row.at(0).as_str()? {
            "n" => self.reference(file, row, env, depth),
            "g" => match slot(env, row.at(1).as_str()?) {
                Some(Slot::Known(ty)) => Some(ty.clone()),
                Some(Slot::Unknown) => None,
                _ => self.ty(file, number(row.at(2)), env, depth),
            },
            "q" => {
                let owner = self.row(file, of);
                let owner = match owner.at(0).as_str()? {
                    "v" => self.space(file, owner.at(1).as_str()?, depth)?,
                    _ => self.ty(file, of, env, depth)?,
                };
                let name = row.at(2).as_str()?;
                let found = match owner {
                    Ty::Module(module) => self.export(module, name, true, depth)?,
                    Ty::Space(file, space) => match self.inside(file, space, name, true, depth) {
                        Some(found) => found,
                        // A namespace in a namespace.
                        None => self.inside(file, space, name, false, depth)?,
                    },
                    _ => return None,
                };
                let args = self.all(file, row.at(3), env, depth);
                self.apply(found, args, depth)
            }
            "k" => Some(match row.at(1).as_str()? {
                "null" | "undefined" | "void" | "never" => Ty::Null,
                "object" => return None,
                name => Ty::Prim(name),
            }),
            "s" => Some(Ty::Str(row.at(1).as_str()?)),
            "im" => {
                let spec = row.at(1).as_str()?;
                if let Some((owner, start)) = self.block_of(spec) {
                    let (_, decl) = self.decl(owner, &format!("{spec}@{start}"))?;
                    return Some(Ty::Space(owner, decl));
                }
                Some(Ty::Module(self.module_of(file, spec)?))
            }
            "|" => {
                let arms = self.all(file, row.at(1), env, depth);
                union(arms)
            }
            "&" => {
                let arms = self.all(file, row.at(1), env, depth);
                if arms.iter().all(Option::is_none) {
                    return None;
                }
                // `Omit<A, 'b'> & { b: B }`: another part has the member that is left out.
                let omits = |at: Cell<'a>| {
                    let row = self.row(file, number(at));
                    row.at(0) == "n" && row.at(1) == "Omit"
                };
                let mut arms: Vec<_> = row.at(1).list().iter().map(omits).zip(arms).collect();
                arms.sort_by_key(|(omits, _)| *omits);
                let arms = arms.into_iter().map(|(_, arm)| arm).collect();
                Some(Ty::Both(Rc::new(arms)))
            }
            "a" => {
                let of = self.ty(file, of, env, depth);
                self.standard("Array", vec![of])
            }
            "f" | "nf" | "o" | "u" | "al" => Some(Ty::Row(here())),
            "tq" | "l" => self.ty(file, of, env, depth),
            "ix" => {
                let object = self.ty(file, of, env, depth)?;
                let key = self.ty(file, number(row.at(2)), env, depth)?;
                self.index(&object, &key, depth)
            }
            "ko" => Some(Ty::Prim("string")),
            "is" => Some(Ty::Prim("boolean")),
            "v" => self.global(file, row.at(1).as_str()?, false, depth),
            "d" => {
                let (key, _) = self.decl(file, row.at(1).as_str()?)?;
                self.of_keys(file, &[key], false, depth)
            }
            "m" => {
                let object = self.ty(file, of, env, depth)?;
                let name = row.at(2).as_str()?;
                self.member_type(&object, name, depth)
            }
            "e" => {
                let object = self.ty(file, of, env, depth)?;
                let key = self.ty(file, number(row.at(2)), env, depth);
                let key = key.unwrap_or(Ty::Prim("number"));
                self.index(&object, &key, depth)
            }
            "it" => {
                let of = self.ty(file, of, env, depth)?;
                self.element(&of, None, depth)
            }
            "w" => {
                let of = self.ty(file, of, env, depth)?;
                self.settled(of, depth)
            }
            "pr" => {
                let of = self.ty(file, of, env, depth);
                let of = of.and_then(|of| self.settled(of, depth));
                self.standard("Promise", vec![of])
            }
            "()" | "nw" => self.result(file, at, env, depth),
            "th" => {
                let (key, decl) = self.decl(file, row.at(1).as_str()?)?;
                let own = Decl {
                    file,
                    key,
                    decl,
                    env: env.clone(),
                };
                Some(if row.at(2) == true {
                    Ty::Class(own)
                } else {
                    Ty::Inst(own)
                })
            }
            "su" => {
                let (key, decl) = self.decl(file, row.at(1).as_str()?)?;
                let own = Decl {
                    file,
                    key,
                    decl,
                    env: env.clone(),
                };
                let parent = self.heir(&own, depth)?;
                Some(match parent {
                    Ty::Class(parent) if row.at(2) != true => Ty::Inst(parent),
                    parent => parent,
                })
            }
            "in" => {
                let class = self.ty(file, of, env, depth)?;
                let narrow = match class {
                    Ty::Class(class) => Ty::Inst(class),
                    other => {
                        let sign = self.constructors(&other, depth)?.into_iter().next()?;
                        self.ty(sign.at.file, number(sign.at.row.at(3)), &sign.at.env, depth)?
                    }
                };
                let own = self.ty(file, number(row.at(2)), env, depth);
                if row.at(3) == true {
                    return Some(self.excluded(own?, &narrow, depth));
                }
                Some(self.narrowed(own, narrow, depth))
            }
            "gd" => {
                let own = self.ty(file, number(row.at(3)), env, depth);
                let choices = self.choices(file, of, env, depth).unwrap_or_default();
                let Some(choice) = choices.first() else {
                    return own;
                };
                let result = self.row(choice.at.file, number(choice.at.row.at(3)));
                let parameter = choice.at.row.at(2).at(number(row.at(2)));
                if result.at(0) != "is" || result.at(1).as_str() != parameter.at(0).as_str() {
                    return own;
                }
                let ty = number(result.at(2));
                match self.ty(choice.at.file, ty, &choice.at.env, depth) {
                    narrow if row.at(4) == true => Some(self.excluded(own?, &narrow?, depth)),
                    Some(narrow) => Some(self.narrowed(own, narrow, depth)),
                    None => None,
                }
            }
            "ds" => {
                let own = self.ty(file, of, env, depth)?;
                let (name, text) = (row.at(2).as_str()?, row.at(3).as_str()?);
                let mut kept = Vec::new();
                for arm in arms(&own) {
                    let ty = arm.as_ref().and_then(|a| self.member_type(a, name, depth));
                    if row.at(4) == true {
                        if !matches!(ty, Some(Ty::Str(own)) if own == text) {
                            kept.push(arm);
                        }
                        continue;
                    }
                    let fits = match ty {
                        Some(Ty::Str(own)) => own == text,
                        Some(Ty::Union(list)) => {
                            let other =
                                |t: &Option<Ty>| matches!(t, Some(Ty::Str(o)) if *o != text);
                            !list.iter().all(other)
                        }
                        Some(Ty::Null) => false,
                        _ => !matches!(arm, Some(Ty::Null)),
                    };
                    if fits {
                        kept.push(arm);
                    }
                }
                if kept.is_empty() {
                    return None;
                }
                union(kept)
            }
            "ar" => {
                let choices = self.choices(file, of, env, depth)?;
                let wanted = number(row.at(2));
                let mut types = Vec::new();
                for choice in choices.iter() {
                    let (row, rest) = parameter(choice.at.row, wanted)?;
                    let ty = self.ty(choice.at.file, row, &choice.at.env, depth);
                    let ty = match rest {
                        Some(at) => ty.and_then(|ty| self.element(&ty, Some(wanted - at), depth)),
                        None => ty,
                    };
                    types.push(ty);
                }
                union(types)
            }
            "jx" => {
                let component = self.ty(file, of, env, depth)?;
                if let Ty::Class(class) = component {
                    return self.member_type(&Ty::Inst(class), "props", depth);
                }
                let mut types = Vec::new();
                for sign in self.signatures(&component, depth)? {
                    let first = number(sign.at.row.at(2).at(0).at(1));
                    types.push(self.ty(sign.at.file, first, &sign.at.env, depth));
                }
                union(types)
            }
            "cm" => {
                let object = some(self.ty(file, of, env, depth)?)?;
                let name = row.at(2).as_str()?;
                let mut types = Vec::new();
                for arm in arms(&object) {
                    let arm = arm?;
                    let found = self.members(&arm, name, depth);
                    let found = match found {
                        None if name != "[]" => self.members(&arm, "[]", depth),
                        found => found,
                    };
                    match found {
                        Some(found) => {
                            for item in found {
                                types.push(self.type_of(&item, depth));
                            }
                        }
                        // Another alternative has the member.
                        None => continue,
                    }
                }
                if types.is_empty() {
                    return None;
                }
                union(types)
            }
            "ce" => {
                let object = some(self.ty(file, of, env, depth)?)?;
                self.element(&object, Some(number(row.at(2))), depth)
            }
            "cr" => {
                let function = some(self.ty(file, of, env, depth)?)?;
                let mut types = Vec::new();
                for sign in self.expected_signatures(&function, depth)? {
                    types.push(self.ty(
                        sign.at.file,
                        number(sign.at.row.at(3)),
                        &sign.at.env,
                        depth,
                    ));
                }
                union(types)
            }
            tag @ ("cp" | "cs") => {
                let function = some(self.ty(file, of, env, depth)?)?;
                let mut types: Vec<Option<Ty>> = Vec::new();
                for sign in self.expected_signatures(&function, depth)? {
                    let wanted = number(row.at(2));
                    // One with fewer parameters cannot decide this one.
                    let Some((row, rest)) = parameter(sign.at.row, wanted) else {
                        continue;
                    };
                    let ty = self.ty(sign.at.file, row, &sign.at.env, depth);
                    types.push(match rest {
                        Some(_) if tag == "cs" => ty,
                        Some(at) => ty.and_then(|ty| self.element(&ty, Some(wanted - at), depth)),
                        None => ty,
                    });
                }
                if types.is_empty() {
                    return None;
                }
                self.agreed(types)
            }
            _ => None,
        }
    }

    /// One type if all alternatives have the same class or interface.
    fn agreed(&mut self, types: Vec<Option<Ty<'a>>>) -> Option<Ty<'a>> {
        let mut found: Vec<Ty<'a>> = Vec::new();
        for ty in types {
            let ty = ty?;
            if !found.iter().any(|f| same(f, &ty)) {
                found.push(ty);
            }
        }
        let first = found.first()?.clone();
        if found.len() == 1 {
            return Some(first);
        }
        let own = match some(first.clone())? {
            Ty::Inst(own) => own,
            _ => return None,
        };
        for ty in &found[1..] {
            match some(ty.clone())? {
                Ty::Inst(other) if other.is(&own) => {}
                _ => return None,
            }
        }
        // The arguments differ, so members that depend on them are unknown.
        let names = own
            .decl
            .at(1)
            .list()
            .iter()
            .filter_map(|g| g.at(0).as_str());
        let env = extend(&None, names.map(|n| (n, Slot::Unknown)).collect());
        Some(Ty::Inst(Decl { env, ..own }))
    }

    /// A type after a check. The declared one stays if it is already more exact.
    fn narrowed(&mut self, own: Option<Ty<'a>>, narrow: Ty<'a>, depth: usize) -> Ty<'a> {
        let Some(own) = own else { return narrow };
        let mut kept = Vec::new();
        for arm in arms(&own) {
            if let Some(ty) = &arm {
                if !matches!(ty, Ty::Null) && self.fits(ty, &narrow, depth) == Fits::Yes {
                    kept.push(arm);
                }
            }
        }
        if kept.is_empty() {
            return narrow;
        }
        union(kept).unwrap_or(narrow)
    }

    /// What is left of a type after a check that failed.
    fn excluded(&mut self, own: Ty<'a>, narrow: &Ty<'a>, depth: usize) -> Ty<'a> {
        let mut kept = arms(&own);
        kept.retain(|arm| match arm {
            Some(arm) => self.fits(arm, narrow, depth) != Fits::Yes,
            None => true,
        });
        if kept.is_empty() {
            return own;
        }
        union(kept).unwrap_or(own)
    }

    /// A type by its name.
    fn reference(
        &mut self,
        file: File<'a>,
        row: Row<'a>,
        env: &Env<'a>,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let name = row.at(1).as_str()?;
        let found = if name.contains('@') {
            let (key, _) = self.decl(file, name)?;
            self.of_keys(file, &[key], true, depth)
        } else {
            self.global(file, name, true, depth)
        };
        let args = self.all(file, row.at(2), env, depth);
        if let Some(found) = found {
            return self.apply(found, args, depth);
        }
        let known = !is_lib(file)
            && (!self.top(file, name).is_empty()
                || self
                    .files
                    .outline(file.value)
                    .bound(file.value, name)
                    .next()
                    .is_some());
        if known {
            return None;
        }
        let mut args = args.into_iter();
        let first = args.next().flatten();
        match name {
            "Partial" | "Required" | "Readonly" | "Pick" | "Omit" | "NoInfer" => first,
            "NonNullable" => some(first?),
            "Awaited" => self.settled(first?, depth),
            "Exclude" | "Extract" => {
                let (from, with) = (first?, args.next().flatten()?);
                let mut kept = Vec::new();
                for arm in arms(&from) {
                    let fits = self.fits(arm.as_ref()?, &with, depth);
                    match fits {
                        Fits::Maybe => return None,
                        fits if (fits == Fits::Yes) == (name == "Extract") => kept.push(arm),
                        _ => (),
                    }
                }
                union(kept)
            }
            "ReturnType" => {
                let mut types = Vec::new();
                for sign in self.signatures(&first?, depth)? {
                    types.push(self.ty(
                        sign.at.file,
                        number(sign.at.row.at(3)),
                        &sign.at.env,
                        depth,
                    ));
                }
                types.pop()?
            }
            "InstanceType" => match first? {
                Ty::Class(class) => Some(Ty::Inst(class)),
                other => {
                    let sign = self.constructors(&other, depth)?.pop()?;
                    self.ty(sign.at.file, number(sign.at.row.at(3)), &sign.at.env, depth)
                }
            },
            _ => None,
        }
    }

    /// A declaration with type arguments. An alias gives the type it stands for.
    fn apply(&mut self, found: Ty<'a>, args: Vec<Option<Ty<'a>>>, depth: usize) -> Option<Ty<'a>> {
        let Ty::Inst(own) = found else {
            return Some(found);
        };
        let env = self.bind(own.decl.at(1), args, own.file, &own.env, depth);
        if own.kind() == "t" {
            return self.ty(own.file, number(own.decl.at(2)), &env, depth);
        }
        Some(Ty::Inst(Decl { env, ..own }))
    }

    fn settled(&mut self, ty: Ty<'a>, depth: usize) -> Option<Ty<'a>> {
        match &ty {
            Ty::Union(arms) => {
                let arms: Vec<_> = arms
                    .iter()
                    .map(|a| self.settled(a.clone()?, depth))
                    .collect();
                union(arms)
            }
            Ty::Inst(own) if own.standard("Promise") || own.standard("PromiseLike") => {
                match slot(&own.env, "T")? {
                    Slot::Known(ty) => Some(ty.clone()),
                    _ => None,
                }
            }
            Ty::Inst(own) if !is_lib(own.file) && depth < MAX_DEPTH => {
                // A class derived from Promise.
                let base = self.base(own, "Promise", depth);
                match base.as_ref().and_then(|b| slot(&b.env, "T")) {
                    Some(Slot::Known(inner)) => Some(inner.clone()),
                    Some(_) => None,
                    None => Some(ty),
                }
            }
            _ => Some(ty),
        }
    }

    /// The standard type that a class or interface derives from.
    fn base(&mut self, own: &Decl<'a>, name: &str, depth: usize) -> Option<Decl<'a>> {
        let mut pending = vec![own.clone()];
        let mut seen = 0;
        while let Some(at) = pending.pop() {
            if at.standard(name) {
                return Some(at);
            }
            seen += 1;
            if seen > 24 {
                return None;
            }
            pending.extend(self.above(&at, depth));
        }
        None
    }

    /// Classes and interfaces that a declaration extends or implements.
    fn above(&mut self, own: &Decl<'a>, depth: usize) -> Vec<Decl<'a>> {
        let mut found = Vec::new();
        let links = match own.kind() {
            "c" => {
                if let Some(Ty::Class(parent)) = self.heir(own, depth) {
                    found.push(parent);
                }
                own.decl.at(4)
            }
            "i" => own.decl.at(2),
            _ => return found,
        };
        for ty in self.all(own.file, links, &own.env, depth + 1) {
            if let Some(Ty::Inst(parent)) = ty {
                found.push(parent);
            }
        }
        found
    }

    /// The value after `extends`, as a class with its type arguments if it is one.
    fn heir(&mut self, own: &Decl<'a>, depth: usize) -> Option<Ty<'a>> {
        let value = self.ty(own.file, number(own.decl.at(2)), &None, depth + 1)?;
        let args = self.all(own.file, own.decl.at(3), &own.env, depth + 1);
        match value {
            Ty::Class(parent) => {
                let env = self.bind(parent.decl.at(1), args, parent.file, &parent.env, depth + 1);
                Some(Ty::Class(Decl { env, ..parent }))
            }
            other => Some(other),
        }
    }

    fn index(&mut self, object: &Ty<'a>, key: &Ty<'a>, depth: usize) -> Option<Ty<'a>> {
        match key {
            Ty::Str(name) => self.member_type(object, name, depth),
            Ty::Union(keys) => {
                let types: Vec<_> = keys
                    .iter()
                    .map(|k| self.index(object, k.as_ref()?, depth))
                    .collect();
                union(types)
            }
            Ty::Prim("number") if matches!(some(object.clone())?, Ty::Row(at) if at.row.at(0) != "o") => {
                self.element(object, None, depth)
            }
            _ => self.member_type(object, "[]", depth),
        }
    }

    /// What a loop over a value yields, or its element at a place.
    fn element(&mut self, ty: &Ty<'a>, at: Option<usize>, depth: usize) -> Option<Ty<'a>> {
        match ty {
            Ty::Row(row) if row.row.at(0) == "u" => {
                let items = row.row.at(1).list();
                let of = |this: &mut Self, item: Cell<'a>| {
                    let ty = this.ty(row.file, number(item.at(0)), &row.env, depth);
                    if flags_of(item) & REST != 0 {
                        ty.and_then(|ty| this.element(&ty, None, depth))
                    } else {
                        ty
                    }
                };
                if let Some(at) = at {
                    let before = items.iter().take(at + 1);
                    let rest = before.clone().find(|i| flags_of(*i) & REST != 0);
                    let item = rest.or_else(|| items.get(at))?;
                    return of(self, item);
                }
                let types: Vec<_> = items.iter().map(|i| of(self, i)).collect();
                union(types)
            }
            Ty::Row(row) if row.row.at(0) == "al" => {
                let items = row.row.at(1).list();
                let direct = |r: Cell<'a>| self.row(row.file, number(r)).at(0) != "it";
                if let Some(item) = at.and_then(|at| items.get(at)) {
                    if items.iter().take(at.unwrap_or(0) + 1).all(direct) {
                        return self.ty(row.file, number(item), &row.env, depth);
                    }
                }
                let types = self.all(row.file, row.row.at(1), &row.env, depth);
                if types.is_empty() {
                    return None;
                }
                union(types)
            }
            Ty::Union(arms) => {
                let types: Vec<_> = arms
                    .iter()
                    .filter(|a| !matches!(a, Some(Ty::Null)))
                    .map(|a| self.element(a.as_ref()?, at, depth))
                    .collect();
                union(types)
            }
            Ty::Str(_) | Ty::Prim("string") => Some(Ty::Prim("string")),
            _ => {
                if let Some(found) = self.member_type(ty, "__item", depth) {
                    return Some(found);
                }
                self.member_type(ty, "__later", depth)
            }
        }
    }

    // Members

    fn member_type(&mut self, object: &Ty<'a>, name: &str, depth: usize) -> Option<Ty<'a>> {
        let found = self.members(object, name, depth)?;
        let types: Vec<_> = found.iter().map(|f| self.type_of(f, depth)).collect();
        if types.is_empty() {
            return None;
        }
        union(types)
    }

    fn type_of(&mut self, found: &Found<'a>, depth: usize) -> Option<Ty<'a>> {
        if found.ty.is_some() || found.key.is_some() {
            return found.ty.clone();
        }
        let first = *found.items.first()?;
        if flags(first) & ACCESSOR != 0 {
            // The getter has no parameter.
            let row = |i: Cell<'a>| self.row(found.file, number(i.at(1)));
            let getter = found
                .items
                .iter()
                .find(|i| row(**i).at(2).list().is_empty())
                .copied();
            return match getter {
                Some(getter) => self.ty(found.file, number(row(getter).at(3)), &found.env, depth),
                None => self.ty(
                    found.file,
                    number(row(first).at(2).at(0).at(1)),
                    &found.env,
                    depth,
                ),
            };
        }
        if flags(first) & METHOD != 0 {
            let items = self.visible(&found.items).into_iter().map(|item| At {
                file: found.file,
                row: self.row(found.file, number(item.at(1))),
                env: found.env.clone(),
            });
            return Some(Ty::Methods(Rc::new(items.collect())));
        }
        self.ty(found.file, number(first.at(1)), &found.env, depth)
    }

    /// Declarations of a member, one for each alternative of the type.
    fn members(&mut self, object: &Ty<'a>, name: &str, depth: usize) -> Option<Vec<Found<'a>>> {
        self.memo.steps += 1;
        if depth > MAX_DEPTH || self.memo.steps > MAX_STEPS {
            return None;
        }
        let depth = depth + 1;
        let one = |found: Option<Found<'a>>| found.map(|f| vec![f]);
        match object {
            Ty::Null | Ty::Var(_) => None,
            Ty::Prim(prim) => {
                let name_of = match *prim {
                    "string" => "String",
                    "number" => "Number",
                    "boolean" => "Boolean",
                    "symbol" => "Symbol",
                    _ => return None,
                };
                let object = self.standard(name_of, Vec::new())?;
                self.members(&object, name, depth)
            }
            Ty::Str(_) => self.members(&Ty::Prim("string"), name, depth),
            Ty::Enum(_) => None,
            Ty::Inst(own) => one(self.instance_member(own, name, object, depth)),
            Ty::Class(own) => {
                if name == "prototype" {
                    return Some(vec![Found {
                        file: own.file,
                        items: Vec::new(),
                        env: None,
                        ty: Some(Ty::Inst(own.clone())),
                        key: None,
                    }]);
                }
                if let Some(found) = self.class_member(own, name, true, object, depth) {
                    return Some(vec![found]);
                }
                let (file, key) = (own.file, own.key);
                self.sibling(file, split(key).0, name, depth)
            }
            Ty::Functions(file, keys) => {
                let own = split(keys.first()?).0;
                self.sibling(*file, own, name, depth)
            }
            Ty::Methods(_) => None,
            Ty::Module(module) => {
                let language = self.lang_of(*module)?;
                // The name lives in the row, not in the module.
                let name = self.interned(name);
                let ty = self.export(*module, name, false, depth);
                let node = self.found(*module, name, language, Want::Any);
                let (file, key) = match node {
                    Some((owner, node)) => {
                        let keys = self.top(owner, node["name"].as_str()?);
                        (owner, keys.first().copied())
                    }
                    None => (*module, None),
                };
                if ty.is_none() && key.is_none() {
                    return None;
                }
                let key = match &ty {
                    Some(Ty::Class(own)) => Some(own.key),
                    Some(Ty::Functions(_, keys)) => keys.first().copied(),
                    _ => key,
                };
                Some(vec![Found {
                    file,
                    items: Vec::new(),
                    env: None,
                    ty,
                    key,
                }])
            }
            Ty::Space(file, space) => {
                let keys = space.at(1).entry(name)?.1.list();
                let keys: Vec<_> = keys.iter().filter_map(Cell::as_str).collect();
                let ty = self.of_keys(*file, &keys, false, depth);
                Some(vec![Found {
                    file: *file,
                    items: Vec::new(),
                    env: None,
                    ty,
                    key: keys.first().copied(),
                }])
            }
            Ty::Union(arms) => {
                let mut found = Vec::new();
                for arm in arms.iter() {
                    match arm {
                        Some(Ty::Null) => (),
                        arm => found.extend(self.members(arm.as_ref()?, name, depth)?),
                    }
                }
                (!found.is_empty()).then_some(found)
            }
            Ty::Both(arms) => {
                let known = arms.iter().flatten();
                for arm in known {
                    if let Some(found) = self.members(arm, name, depth) {
                        return Some(found);
                    }
                }
                None
            }
            Ty::Row(at) => match at.row.at(0).as_str()? {
                "o" => {
                    let items: Vec<_> = at
                        .row
                        .at(1)
                        .list()
                        .iter()
                        .filter(|m| m.at(0) == *name)
                        .collect();
                    if !items.is_empty() {
                        return Some(vec![Found {
                            file: at.file,
                            items,
                            env: extend(&at.env, vec![("this", Slot::Known(object.clone()))]),
                            ty: None,
                            key: None,
                        }]);
                    }
                    for spread in at.row.at(2).list().iter().rev() {
                        let of = self.ty(at.file, number(spread), &at.env, depth)?;
                        if let Some(found) = self.members(&some(of)?, name, depth) {
                            return Some(found);
                        }
                    }
                    if name == "[]" || at.row.at(3).as_u64() == Some(1) {
                        return None;
                    }
                    self.indexed(object, depth)
                }
                "u" | "al" => {
                    let of = self.element(object, None, depth);
                    let array = self.standard("Array", vec![of])?;
                    self.members(&array, name, depth)
                }
                _ => None,
            },
        }
    }

    /// A member through an index signature has a type but no declaration.
    fn indexed(&mut self, object: &Ty<'a>, depth: usize) -> Option<Vec<Found<'a>>> {
        let ty = self.member_type(object, "[]", depth)?;
        Some(vec![Found {
            file: lib(),
            items: Vec::new(),
            env: None,
            ty: Some(ty),
            key: None,
        }])
    }

    /// A member of the namespace that shares the name of a class or function.
    fn sibling(
        &mut self,
        file: File<'a>,
        own: &str,
        name: &str,
        depth: usize,
    ) -> Option<Vec<Found<'a>>> {
        let keys = self.top(file, own);
        let mut decls = keys.into_iter().filter_map(|k| self.decl(file, k));
        let (_, space) = decls.find(|(_, d)| d.at(0) == "s")?;
        self.members(&Ty::Space(file, space), name, depth)
    }

    /// The name as a string that lives as long as the snapshot.
    fn interned(&self, name: &str) -> &'a str {
        if let Some((name, _)) = self.names.get_key_value(name) {
            return name;
        }
        ""
    }

    fn instance_member(
        &mut self,
        own: &Decl<'a>,
        name: &str,
        object: &Ty<'a>,
        depth: usize,
    ) -> Option<Found<'a>> {
        if own.kind() == "c" {
            return self.class_member(own, name, false, object, depth);
        }
        self.interface_member(own, name, object, depth)
            .or_else(|| match name {
                "[]" | "()" | "new" | "__item" | "__later" | "constructor" => None,
                _ => {
                    let ty = self.interface_member(own, "[]", object, depth)?;
                    let ty = self.type_of(&ty, depth);
                    Some(Found {
                        file: lib(),
                        items: Vec::new(),
                        env: None,
                        ty,
                        key: None,
                    })
                }
            })
    }

    fn class_member(
        &mut self,
        own: &Decl<'a>,
        name: &str,
        fixed: bool,
        object: &Ty<'a>,
        depth: usize,
    ) -> Option<Found<'a>> {
        let mut at = own.clone();
        for _ in 0..24 {
            let items: Vec<_> = at
                .decl
                .at(5)
                .list()
                .iter()
                .filter(|m| m.at(0) == *name && (flags(*m) & STATIC != 0) == fixed)
                .collect();
            if !items.is_empty() {
                return Some(Found {
                    file: at.file,
                    items,
                    env: extend(&at.env, vec![("this", Slot::Known(object.clone()))]),
                    ty: None,
                    key: None,
                });
            }
            if !fixed {
                // An interface with the name of the class adds members.
                let keys = self.top(at.file, split(at.key).0);
                let merged = keys
                    .into_iter()
                    .filter_map(|k| self.decl(at.file, k))
                    .find(|(_, d)| d.at(0) == "i");
                if let Some((key, decl)) = merged {
                    let own = Decl {
                        key,
                        decl,
                        ..at.clone()
                    };
                    if let Some(found) = self.interface_member(&own, name, object, depth) {
                        return Some(found);
                    }
                }
            }
            match self.heir(&at, depth)? {
                Ty::Class(parent) => at = parent,
                other if !fixed => {
                    // A value with a construct signature, as a mixin returns.
                    let sign = self.constructors(&other, depth)?.pop()?;
                    let row = number(sign.at.row.at(3));
                    let of = self.ty(sign.at.file, row, &sign.at.env, depth)?;
                    return self.members(&of, name, depth)?.pop();
                }
                other => return self.members(&other, name, depth)?.pop(),
            }
        }
        None
    }

    fn interface_member(
        &mut self,
        own: &Decl<'a>,
        name: &str,
        object: &Ty<'a>,
        depth: usize,
    ) -> Option<Found<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let keys = self.top(own.file, split(own.key).0);
        let mut decls: Vec<Cell<'a>> = keys
            .into_iter()
            .filter_map(|k| self.decl(own.file, k))
            .filter(|(_, d)| d.at(0) == "i")
            .map(|(_, d)| d)
            .collect();
        if !decls.iter().any(|d| d.same(own.decl)) {
            decls = vec![own.decl];
        }
        let mut items: Vec<Cell<'a>> = Vec::new();
        for decl in &decls {
            items.extend(decl.at(3).list().iter().filter(|m| m.at(0) == *name));
        }
        if !items.is_empty() {
            return Some(Found {
                file: own.file,
                items,
                env: extend(&own.env, vec![("this", Slot::Known(object.clone()))]),
                ty: None,
                key: None,
            });
        }
        for decl in decls {
            for parent in self.all(own.file, decl.at(2), &own.env, depth + 1) {
                let Some(parent) = parent else { continue };
                let found = match &parent {
                    Ty::Inst(parent) if parent.kind() == "i" => {
                        self.interface_member(parent, name, object, depth + 1)
                    }
                    parent => self
                        .members(parent, name, depth + 1)
                        .and_then(|mut found| found.pop()),
                };
                if found.is_some() {
                    return found;
                }
            }
        }
        None
    }

    // Calls

    fn signatures(&mut self, ty: &Ty<'a>, depth: usize) -> Option<Vec<Signature<'a>>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let sign = |at: At<'a>| Signature {
            line: at.row.at(4).as_u64().unwrap_or(0),
            at,
        };
        match ty {
            Ty::Row(at) if at.row.at(0) == "f" => Some(vec![sign(at.clone())]),
            Ty::Methods(list) => Some(list.iter().cloned().map(sign).collect()),
            Ty::Functions(file, keys) => {
                let decls: Vec<_> = keys.iter().filter_map(|k| self.decl(*file, k)).collect();
                let open = decls.iter().any(|(_, d)| d.at(2) != true);
                let decls = decls.into_iter().filter(|(_, d)| !open || d.at(2) != true);
                let all = decls.map(|(_, d)| {
                    sign(At {
                        file: *file,
                        row: self.row(*file, number(d.at(1))),
                        env: None,
                    })
                });
                Some(all.collect())
            }
            Ty::Row(at) if at.row.at(0) != "o" => None,
            Ty::Inst(_) | Ty::Row(_) => {
                let mut found = Vec::new();
                for part in self.members(ty, "()", depth + 1)? {
                    for item in &part.items {
                        let row = self.row(part.file, number(item.at(1)));
                        found.push(sign(At {
                            file: part.file,
                            row,
                            env: part.env.clone(),
                        }));
                    }
                }
                (!found.is_empty()).then_some(found)
            }
            Ty::Both(arms) => {
                let mut found = Vec::new();
                for arm in arms.iter().flatten() {
                    found.extend(self.signatures(arm, depth + 1).into_iter().flatten());
                }
                (!found.is_empty()).then_some(found)
            }
            Ty::Union(_) => match some(ty.clone())? {
                Ty::Union(_) => None,
                one => self.signatures(&one, depth + 1),
            },
            _ => None,
        }
    }

    /// Signatures of all functions that a type can stand for.
    fn expected_signatures(&mut self, ty: &Ty<'a>, depth: usize) -> Option<Vec<Signature<'a>>> {
        let mut found = Vec::new();
        for arm in arms(ty) {
            let arm = arm?;
            match self.signatures(&arm, depth) {
                Some(list) => found.extend(list),
                None if self.callable(&arm, depth) == Fits::No => {}
                None => return None,
            }
        }
        (!found.is_empty()).then_some(found)
    }

    fn constructors(&mut self, ty: &Ty<'a>, depth: usize) -> Option<Vec<Signature<'a>>> {
        let sign = |at: At<'a>| Signature {
            line: at.row.at(4).as_u64().unwrap_or(0),
            at,
        };
        match ty {
            Ty::Row(at) if at.row.at(0) == "nf" => Some(vec![sign(at.clone())]),
            Ty::Inst(_) | Ty::Row(_) => {
                let mut found = Vec::new();
                for part in self.members(ty, "new", depth + 1)? {
                    for item in &part.items {
                        let row = self.row(part.file, number(item.at(1)));
                        found.push(sign(At {
                            file: part.file,
                            row,
                            env: part.env.clone(),
                        }));
                    }
                }
                (!found.is_empty()).then_some(found)
            }
            Ty::Both(arms) => arms
                .iter()
                .flatten()
                .find_map(|arm| self.constructors(arm, depth + 1)),
            _ => None,
        }
    }

    /// The signatures that can accept a call, in order up to the first that surely does.
    fn choices(
        &mut self,
        file: File<'a>,
        call: usize,
        env: &Env<'a>,
        depth: usize,
    ) -> Option<Rc<Vec<Choice<'a>>>> {
        let key = (std::ptr::from_ref(file.value), call);
        let mut order = None;
        if env.is_none() {
            if let Some(found) = self.memo.calls.get(&key) {
                return found.clone();
            }
            order = Some(self.memo.enter(Open::Call(key))?);
        }
        let found = self.choices_inner(file, call, env, depth + 1).map(Rc::new);
        if order.is_some_and(|order| self.memo.leave(Open::Call(key), order, depth)) {
            self.memo.calls.insert(key, found.clone());
        }
        found
    }

    fn choices_inner(
        &mut self,
        file: File<'a>,
        call: usize,
        env: &Env<'a>,
        depth: usize,
    ) -> Option<Vec<Choice<'a>>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let row = self.row(file, call);
        let callee = some(self.ty(file, number(row.at(1)), env, depth)?)?;
        let (signatures, generics) = match &callee {
            Ty::Class(own) if row.at(0) == "nw" => {
                // The parameters of the class are those of its constructor.
                let found = self.class_member(own, "constructor", false, &callee, depth)?;
                let items = self.visible(&found.items).into_iter().map(|item| {
                    let row = self.row(found.file, number(item.at(1)));
                    Signature {
                        line: row.at(4).as_u64().unwrap_or(0),
                        at: At {
                            file: found.file,
                            row,
                            env: found.env.clone(),
                        },
                    }
                });
                (items.collect(), Some(own.decl.at(1)))
            }
            _ if row.at(0) == "nw" => (self.constructors(&callee, depth)?, None),
            _ => (self.signatures(&callee, depth)?, None),
        };
        self.accept(file, row, env, signatures, generics, depth)
    }

    fn accept(
        &mut self,
        file: File<'a>,
        call: Row<'a>,
        env: &Env<'a>,
        signatures: Vec<Signature<'a>>,
        class: Option<Cell<'a>>,
        depth: usize,
    ) -> Option<Vec<Choice<'a>>> {
        let args = call.at(2).list();
        let spread = args.iter().any(Cell::is_list);
        let written = call.at(3).is_list();
        let single = signatures.len() == 1;
        let mut found: Vec<Choice<'a>> = Vec::new();
        for sign in signatures {
            let At {
                file: own,
                row,
                env: outer,
            } = sign.at.clone();
            let parameters = row.at(2).list();
            let needed = parameters
                .iter()
                .filter(|p| flags(*p) & (OPTIONAL | REST) == 0)
                .count();
            let open = parameters.last().is_some_and(|p| flags(p) & REST != 0);
            if !single && !spread && (args.len() < needed || !open && args.len() > parameters.len())
            {
                continue;
            }
            if open && !single && !spread {
                // A tuple says how many there can be.
                let last = parameters.last().map_or(0, |p| number(p.at(1)));
                if let Some(Ty::Row(rest)) = self.ty(own, last, &outer, depth) {
                    let items = rest.row.at(1).list();
                    if rest.row.at(0) == "u" && items.iter().all(|i| flags_of(i) & REST == 0) {
                        let given = (args.len() + 1).saturating_sub(parameters.len());
                        let least = items
                            .iter()
                            .filter(|i| flags_of(*i) & OPTIONAL == 0)
                            .count();
                        if given < least || given > items.len() {
                            continue;
                        }
                    }
                }
            }
            let generics = class.unwrap_or(row.at(1));
            let names: Vec<&'a str> = generics
                .list()
                .iter()
                .filter_map(|g| g.at(0).as_str())
                .collect();
            let mut certain = !spread;
            let mut open = Vec::new();
            let bound = if names.is_empty() {
                outer
            } else if written {
                let types = self.all(file, call.at(3), env, depth);
                if types.len() > names.len() {
                    continue;
                }
                self.bind(generics, types, own, &outer, depth)
            } else {
                let first = self.memo.vars;
                self.memo.vars += names.len();
                let vars = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| (*n, Slot::Known(Ty::Var(first + i))));
                let inner = extend(&outer, vars.collect());
                let mut known: FastMap<usize, Ty<'a>> = FastMap::default();
                for (at, arg) in args.iter().enumerate() {
                    if arg.is_list() {
                        break;
                    }
                    let row_of = self.row(file, number(arg));
                    let Some(pattern) = self.parameter_type(own, row, &inner, at, depth) else {
                        continue;
                    };
                    // A function with parameters of unknown type waits for the others.
                    let waits =
                        row_of.at(0) == "f" && row_of.at(2).list().iter().any(|p| p.at(3) == true);
                    if waits {
                        continue;
                    }
                    if let Some(ty) = self.ty(file, number(arg), env, depth) {
                        self.infer(&pattern, &ty, &mut known, 0, depth);
                    }
                }
                let slots = names.iter().enumerate().map(|(i, name)| {
                    let slot = match known.remove(&(first + i)) {
                        Some(ty) => Slot::Known(ty),
                        None => {
                            open.push(*name);
                            Slot::Open
                        }
                    };
                    (*name, slot)
                });
                let slots = slots.collect();
                extend(&outer, slots)
            };
            let mut refused = false;
            for (at, arg) in args.iter().enumerate() {
                if arg.is_list() {
                    break;
                }
                // Without another signature the arguments decide nothing.
                if single {
                    break;
                }
                let Some((place, _)) = parameter(row, at) else {
                    refused = true;
                    break;
                };
                if place == 0 {
                    continue;
                }
                let wanted = self.parameter_type(own, row, &bound, at, depth);
                let fits = match wanted {
                    Some(wanted) => self.argument(file, number(arg), env, &wanted, depth),
                    None => Fits::Maybe,
                };
                match fits {
                    Fits::Yes => {}
                    Fits::Maybe => certain = false,
                    Fits::No => {
                        refused = true;
                        break;
                    }
                }
            }
            if refused {
                continue;
            }
            found.push(Choice {
                at: At {
                    file: own,
                    row,
                    env: bound,
                },
                line: sign.line,
                certain,
                open,
            });
            if certain {
                break;
            }
        }
        (!found.is_empty()).then_some(found)
    }

    fn parameter_type(
        &mut self,
        file: File<'a>,
        function: Row<'a>,
        env: &Env<'a>,
        at: usize,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let (row, rest) = parameter(function, at)?;
        let ty = self.ty(file, row, env, depth)?;
        match rest {
            Some(first) => self.element(&ty, Some(at - first), depth),
            None => Some(ty),
        }
    }

    /// Whether an argument fits. The types of its own parameters come from the call.
    fn argument(
        &mut self,
        file: File<'a>,
        arg: usize,
        env: &Env<'a>,
        wanted: &Ty<'a>,
        depth: usize,
    ) -> Fits {
        let row = self.row(file, arg);
        if row.at(0) != "f" {
            return match self.ty(file, arg, env, depth) {
                Some(ty) => self.fits(&ty, wanted, depth),
                None => Fits::Maybe,
            };
        }
        let needed = row
            .at(2)
            .list()
            .iter()
            .filter(|p| flags(*p) & (OPTIONAL | REST) == 0)
            .count();
        let mut best = Fits::No;
        for arm in arms(wanted) {
            let Some(arm) = arm else {
                best = Fits::Maybe;
                continue;
            };
            if matches!(arm, Ty::Var(_)) {
                return Fits::Yes;
            }
            let Some(signatures) = self.signatures(&arm, depth) else {
                if self.callable(&arm, depth) != Fits::No && best == Fits::No {
                    best = Fits::Maybe;
                }
                continue;
            };
            let takes = signatures.iter().any(|s| {
                let own = s.at.row.at(2).list();
                own.len() >= needed || own.last().is_some_and(|p| flags(p) & REST != 0)
            });
            if takes {
                return Fits::Yes;
            }
        }
        best
    }

    /// Whether a value of this type can be a function.
    fn callable(&mut self, ty: &Ty<'a>, depth: usize) -> Fits {
        match ty {
            Ty::Null | Ty::Prim(_) | Ty::Str(_) | Ty::Enum(_) => Fits::No,
            Ty::Row(at) if at.row.at(0) != "o" => match at.row.at(0).as_str() {
                Some("u" | "al") => Fits::No,
                _ => Fits::Yes,
            },
            Ty::Inst(own) if own.standard("Function") => Fits::Yes,
            Ty::Inst(_) | Ty::Row(_) => match self.signatures(ty, depth) {
                Some(_) => Fits::Yes,
                // A function has none of the members that a type asks for.
                None if self.asks(ty) => Fits::No,
                None => Fits::Maybe,
            },
            _ => Fits::Maybe,
        }
    }

    /// Whether a type has a member that must be there.
    fn asks(&mut self, ty: &Ty<'a>) -> bool {
        let items = match ty {
            Ty::Inst(own) if own.kind() == "c" => return !own.decl.at(5).list().is_empty(),
            Ty::Inst(own) => own.decl.at(3).list(),
            Ty::Row(at) => at.row.at(1).list(),
            _ => return false,
        };
        items.iter().any(|m| {
            flags(m) & OPTIONAL == 0 && !matches!(m.at(0).as_str(), Some("()" | "new" | "[]"))
        })
    }

    fn result(
        &mut self,
        file: File<'a>,
        call: usize,
        env: &Env<'a>,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let row = self.row(file, call);
        let new = row.at(0) == "nw";
        let callee = if new {
            some(self.ty(file, number(row.at(1)), env, depth)?)
        } else {
            None
        };
        let choices = self.choices(file, call, env, depth);
        if let Some(Ty::Class(own)) = callee {
            // A class without a constructor, or with one that is not known, is still known.
            let env = match choices.as_deref().map(Vec::as_slice) {
                Some([one, ..]) => {
                    let names = own.decl.at(1).list().iter().filter_map(|g| {
                        let name = g.at(0).as_str()?;
                        Some((name, slot(&one.at.env, name).cloned().unwrap_or(Slot::Open)))
                    });
                    extend(&own.env, names.collect())
                }
                _ => {
                    let args = self.all(file, row.at(3), env, depth);
                    self.bind(own.decl.at(1), args, own.file, &own.env, depth)
                }
            };
            return Some(Ty::Inst(Decl { env, ..own }));
        }
        let choices = choices?;
        let mut types = Vec::new();
        for choice in choices.iter() {
            types.push(self.outcome(file, row, env, choice, depth));
        }
        if types.len() > 1 && types.iter().any(Option::is_none) {
            return None;
        }
        if let [Some(first), rest @ ..] = &types[..] {
            // Different results of signatures that all can be meant.
            if !rest.iter().flatten().all(|t| same(first, t)) {
                return self.agreed(types);
            }
        }
        types.into_iter().next()?
    }

    /// The result of one signature.
    fn outcome(
        &mut self,
        file: File<'a>,
        call: Row<'a>,
        env: &Env<'a>,
        choice: &Choice<'a>,
        depth: usize,
    ) -> Option<Ty<'a>> {
        let At {
            file: own,
            row,
            env: mut bound,
        } = choice.at.clone();
        if !choice.open.is_empty() {
            // What the functions among the arguments return decides the rest.
            let first = self.memo.vars;
            self.memo.vars += choice.open.len();
            let names = choice.open.iter().enumerate();
            let vars = names.map(|(i, n)| (*n, Slot::Known(Ty::Var(first + i))));
            let inner = extend(&bound, vars.collect());
            let mut known = FastMap::default();
            for (at, arg) in call.at(2).list().iter().enumerate() {
                if arg.is_list() {
                    break;
                }
                let function = self.row(file, number(arg));
                if function.at(0) != "f" {
                    continue;
                }
                let Some(pattern) = self.parameter_type(own, row, &inner, at, depth) else {
                    continue;
                };
                for sign in self
                    .expected_signatures(&pattern, depth)
                    .unwrap_or_default()
                {
                    let Some(wanted) =
                        self.ty(sign.at.file, number(sign.at.row.at(3)), &sign.at.env, depth)
                    else {
                        continue;
                    };
                    if let Some(ty) = self.ty(file, number(function.at(3)), env, depth) {
                        self.infer(&wanted, &ty, &mut known, 0, depth);
                    }
                }
            }
            let names = choice.open.iter().enumerate();
            let slots = names.map(|(i, name)| {
                let slot = known.remove(&(first + i)).map_or(Slot::Open, Slot::Known);
                (*name, slot)
            });
            bound = extend(&bound, slots.collect());
            // A parameter without an argument has its default.
            let generics = row.at(1).list();
            for generic in generics.iter() {
                let Some(name) = generic.at(0).as_str() else {
                    continue;
                };
                if number(generic.at(2)) != 0 && matches!(slot(&bound, name), Some(Slot::Open)) {
                    let ty = self.ty(own, number(generic.at(2)), &bound, depth);
                    let ty = ty.map_or(Slot::Unknown, Slot::Known);
                    bound = extend(&bound, vec![(name, ty)]);
                }
            }
        }
        self.ty(own, number(row.at(3)), &bound, depth)
    }

    /// Find the types that make `pattern` fit `ty`.
    fn infer(
        &mut self,
        pattern: &Ty<'a>,
        ty: &Ty<'a>,
        known: &mut FastMap<usize, Ty<'a>>,
        level: usize,
        depth: usize,
    ) {
        if level > 6 || depth > MAX_DEPTH {
            return;
        }
        match (pattern, ty) {
            (Ty::Var(var), ty) => {
                let next = match known.get(var) {
                    None => ty.clone(),
                    Some(old) if same(old, ty) => return,
                    Some(old) => {
                        let old = old.clone();
                        match union([Some(old.clone()), Some(ty.clone())]) {
                            Some(both) => both,
                            None => old,
                        }
                    }
                };
                known.insert(*var, next);
            }
            (Ty::Union(parts), ty) => {
                let vars: Vec<_> = parts
                    .iter()
                    .flatten()
                    .filter(|p| matches!(p, Ty::Var(_)))
                    .cloned()
                    .collect();
                let fixed: Vec<_> = parts
                    .iter()
                    .flatten()
                    .filter(|p| !matches!(p, Ty::Var(_)))
                    .cloned()
                    .collect();
                let mut left = Vec::new();
                for arm in arms(ty) {
                    let Some(arm) = arm else {
                        left.push(None);
                        continue;
                    };
                    let mut taken = false;
                    for part in &fixed {
                        let alike = match (part, &arm) {
                            (Ty::Inst(a), Ty::Inst(b)) => {
                                a.is(b) || self.derived(b, a, depth).is_some()
                            }
                            (Ty::Inst(a), Ty::Row(b)) => {
                                a.standard("Array") && b.row.at(0) != "o" && b.row.at(0) != "f"
                            }
                            (Ty::Row(a), Ty::Row(b)) => a.row.at(0) == b.row.at(0),
                            (a, b) => same(a, b),
                        };
                        if alike {
                            taken = true;
                            self.infer(part, &arm, known, level + 1, depth);
                        }
                    }
                    if !taken {
                        if vars.is_empty() {
                            for part in &fixed {
                                self.infer(part, &arm, known, level + 1, depth);
                            }
                        }
                        left.push(Some(arm));
                    }
                }
                if let ([var], false) = (&vars[..], left.is_empty()) {
                    if let Some(rest) = union(left) {
                        self.infer(var, &rest, known, level + 1, depth);
                    }
                }
            }
            (Ty::Both(parts), ty) => {
                for part in parts.iter().flatten() {
                    self.infer(part, ty, known, level + 1, depth);
                }
            }
            (Ty::Inst(own), Ty::Inst(other)) => {
                if let Some(base) = self.derived(other, own, depth) {
                    let args: Vec<_> = own.args().zip(base.args()).collect();
                    for ((_, wanted), (_, given)) in args {
                        if let (Some(Slot::Known(wanted)), Some(Slot::Known(given))) =
                            (wanted, given)
                        {
                            self.infer(&wanted, &given, known, level + 1, depth);
                        }
                    }
                } else {
                    self.infer_members(pattern, ty, known, level, depth);
                }
            }
            (Ty::Inst(own), Ty::Row(at)) if at.row.at(0) == "u" || at.row.at(0) == "al" => {
                if let Some(Slot::Known(wanted)) = slot(&own.env, "T").cloned() {
                    if let Some(item) = self.element(ty, None, depth) {
                        self.infer(&wanted, &item, known, level + 1, depth);
                    }
                }
            }
            (Ty::Row(at), ty) if at.row.at(0) == "u" => {
                for (i, item) in at.row.at(1).list().iter().enumerate() {
                    let wanted = self.ty(at.file, number(item.at(0)), &at.env, depth);
                    let given = self.element(ty, Some(i), depth);
                    if let (Some(wanted), Some(given)) = (wanted, given) {
                        self.infer(&wanted, &given, known, level + 1, depth);
                    }
                }
            }
            (Ty::Inst(_), _) | (Ty::Row(_), _) => {
                let wanted = self.signatures(pattern, depth);
                let given = self.signatures(ty, depth);
                if let (Some(wanted), Some(given)) = (wanted, given) {
                    let (Some(wanted), Some(given)) = (wanted.first(), given.last()) else {
                        return;
                    };
                    for at in 0..wanted.at.row.at(2).list().len().min(4) {
                        let a = self.parameter_type(
                            wanted.at.file,
                            wanted.at.row,
                            &wanted.at.env,
                            at,
                            depth,
                        );
                        let b = self.parameter_type(
                            given.at.file,
                            given.at.row,
                            &given.at.env,
                            at,
                            depth,
                        );
                        if let (Some(a), Some(b)) = (a, b) {
                            self.infer(&a, &b, known, level + 1, depth);
                        }
                    }
                    let rows_of = |s: &Signature<'a>| self.row(s.at.file, number(s.at.row.at(3)));
                    let (mut a, mut b) = (number(wanted.at.row.at(3)), number(given.at.row.at(3)));
                    // `value is S`
                    if rows_of(wanted).at(0) == "is" {
                        if rows_of(given).at(0) != "is" {
                            return;
                        }
                        a = number(rows_of(wanted).at(2));
                        b = number(rows_of(given).at(2));
                    }
                    let a = self.ty(wanted.at.file, a, &wanted.at.env, depth);
                    let b = self.ty(given.at.file, b, &given.at.env, depth);
                    if let (Some(a), Some(b)) = (a, b) {
                        self.infer(&a, &b, known, level + 1, depth);
                    }
                    return;
                }
                self.infer_members(pattern, ty, known, level, depth);
            }
            _ => {}
        }
    }

    fn infer_members(
        &mut self,
        pattern: &Ty<'a>,
        ty: &Ty<'a>,
        known: &mut FastMap<usize, Ty<'a>>,
        level: usize,
        depth: usize,
    ) {
        let items = match pattern {
            Ty::Inst(own) if own.kind() == "i" => own.decl.at(3).list(),
            Ty::Row(at) if at.row.at(0) == "o" => at.row.at(1).list(),
            _ => return,
        };
        if matches!(ty, Ty::Null | Ty::Prim(_) | Ty::Str(_)) {
            return;
        }
        for item in items.iter().take(24) {
            let Some(name) = item.at(0).as_str().filter(|n| !matches!(*n, "()" | "new")) else {
                continue;
            };
            let wanted = self.member_type(pattern, name, depth);
            let Some(wanted) = wanted else { continue };
            let given = match self.member_type(ty, name, depth) {
                None if name == "[]" => match ty {
                    Ty::Row(at) if at.row.at(0) == "o" => {
                        let rows: Vec<_> = at
                            .row
                            .at(1)
                            .list()
                            .iter()
                            .map(|m| number(m.at(1)))
                            .collect();
                        let types: Vec<_> = rows
                            .into_iter()
                            .map(|r| self.ty(at.file, r, &at.env, depth))
                            .collect();
                        if types.is_empty() {
                            None
                        } else {
                            union(types)
                        }
                    }
                    _ => None,
                },
                given => given,
            };
            if let Some(given) = given {
                self.infer(&wanted, &given, known, level + 1, depth);
            }
        }
    }

    /// The declaration `base` with the arguments that `own` gives it.
    fn derived(&mut self, own: &Decl<'a>, base: &Decl<'a>, depth: usize) -> Option<Decl<'a>> {
        let mut pending = vec![own.clone()];
        let mut seen = 0;
        while let Some(at) = pending.pop() {
            if at.is(base) {
                return Some(at);
            }
            seen += 1;
            if seen > 32 {
                return None;
            }
            pending.extend(self.above(&at, depth));
        }
        None
    }

    /// Whether a value of one type can be passed as another.
    fn fits(&mut self, ty: &Ty<'a>, wanted: &Ty<'a>, depth: usize) -> Fits {
        self.memo.steps += 1;
        if depth > MAX_DEPTH || self.memo.steps > MAX_STEPS {
            return Fits::Maybe;
        }
        let depth = depth + 1;
        if let Ty::Union(arms) = ty {
            let mut all = Fits::Yes;
            for arm in arms.iter() {
                let one = match arm {
                    Some(arm) => self.fits(arm, wanted, depth),
                    None => Fits::Maybe,
                };
                match one {
                    Fits::No => return Fits::No,
                    Fits::Maybe => all = Fits::Maybe,
                    Fits::Yes => {}
                }
            }
            return all;
        }
        if let Ty::Union(arms) = wanted {
            let mut best = Fits::No;
            for arm in arms.iter() {
                let one = match arm {
                    Some(arm) => self.fits(ty, arm, depth),
                    None => Fits::Maybe,
                };
                match one {
                    Fits::Yes => return Fits::Yes,
                    Fits::Maybe => best = Fits::Maybe,
                    Fits::No => {}
                }
            }
            return best;
        }
        match (ty, wanted) {
            (_, Ty::Var(_)) => Fits::Yes,
            (Ty::Both(arms), wanted) => {
                let mut best = Fits::No;
                for arm in arms.iter() {
                    let one = match arm {
                        Some(arm) => self.fits(arm, wanted, depth),
                        None => Fits::Maybe,
                    };
                    match one {
                        Fits::Yes => return Fits::Yes,
                        Fits::Maybe => best = Fits::Maybe,
                        Fits::No => {}
                    }
                }
                if best == Fits::No {
                    Fits::Maybe
                } else {
                    best
                }
            }
            (ty, Ty::Both(arms)) => {
                let mut all = Fits::Yes;
                for arm in arms.iter() {
                    let one = match arm {
                        Some(arm) => self.fits(ty, arm, depth),
                        None => Fits::Maybe,
                    };
                    match one {
                        Fits::No => return Fits::No,
                        Fits::Maybe => all = Fits::Maybe,
                        Fits::Yes => {}
                    }
                }
                all
            }
            (Ty::Null, Ty::Null) => Fits::Yes,
            (Ty::Null, _) | (_, Ty::Null) => Fits::No,
            (Ty::Str(a), Ty::Str(b)) | (Ty::Prim(a), Ty::Prim(b)) => {
                if a == b {
                    Fits::Yes
                } else {
                    Fits::No
                }
            }
            (Ty::Str(_), Ty::Prim("string")) => Fits::Yes,
            // The text of a constant is not always known here.
            (Ty::Prim("string"), Ty::Str(_)) => Fits::Maybe,
            (Ty::Prim(_) | Ty::Str(_), Ty::Prim(_) | Ty::Str(_)) => Fits::No,
            (Ty::Enum(a), Ty::Enum(b)) => {
                if a.same(*b) {
                    Fits::Yes
                } else {
                    Fits::No
                }
            }
            (Ty::Enum(_), Ty::Prim("string" | "number")) => Fits::Maybe,
            (Ty::Enum(_), _) => Fits::No,
            (_, Ty::Enum(_)) => Fits::Maybe,
            (Ty::Prim(_) | Ty::Str(_), wanted) => {
                if self.asks(wanted) || self.callable(wanted, depth) == Fits::Yes {
                    Fits::No
                } else {
                    Fits::Maybe
                }
            }
            (_, Ty::Prim(_) | Ty::Str(_)) => Fits::No,
            (Ty::Inst(a), Ty::Inst(b)) if self.derived(a, b, depth).is_some() => {
                // Different arguments can still tell two signatures apart.
                if b.decl.at(1).list().is_empty() || !is_lib(b.file) {
                    return Fits::Yes;
                }
                let base = self.derived(a, b, depth).expect("checked above");
                let args: Vec<_> = base.args().zip(b.args()).collect();
                let mut all = Fits::Yes;
                for ((_, given), (_, wanted)) in args {
                    let one = match (given, wanted) {
                        (Some(Slot::Known(given)), Some(Slot::Known(wanted))) => {
                            self.fits(&given, &wanted, depth)
                        }
                        (_, Some(Slot::Open) | None) => Fits::Yes,
                        _ => Fits::Maybe,
                    };
                    match one {
                        Fits::No => return Fits::No,
                        Fits::Maybe => all = Fits::Maybe,
                        Fits::Yes => {}
                    }
                }
                all
            }
            (Ty::Row(at), Ty::Inst(b)) if matches!(at.row.at(0).as_str(), Some("u" | "al")) => {
                if b.standard("Array") || b.standard("Iterable") || b.standard("ArrayLike") {
                    let wanted = slot(&b.env, "T").cloned();
                    return match (self.element(ty, None, depth), wanted) {
                        (Some(given), Some(Slot::Known(wanted))) => {
                            self.fits(&given, &wanted, depth)
                        }
                        (_, Some(Slot::Open) | None) => Fits::Yes,
                        // An empty list fits every list.
                        (None, _) if at.row.at(1).list().is_empty() => Fits::Yes,
                        _ => Fits::Maybe,
                    };
                }
                if self.asks(wanted) {
                    Fits::No
                } else {
                    Fits::Maybe
                }
            }
            (ty, wanted) => self.structure(ty, wanted, depth),
        }
    }

    /// Compare the members that `wanted` asks for.
    fn structure(&mut self, ty: &Ty<'a>, wanted: &Ty<'a>, depth: usize) -> Fits {
        if let Some(signatures) = self.signatures(wanted, depth) {
            let Some(own) = self.signatures(ty, depth) else {
                return match self.callable(ty, depth) {
                    Fits::No => Fits::No,
                    _ if matches!(ty, Ty::Class(_)) => Fits::No,
                    _ => Fits::Maybe,
                };
            };
            let count = |row: Row<'_>| {
                let all = row.at(2).list().iter();
                all.filter(|p| flags(*p) & (OPTIONAL | REST) == 0).count()
            };
            let takes = signatures.iter().any(|s| {
                let space = s.at.row.at(2).list();
                let rest = space.last().is_some_and(|p| flags(p) & REST != 0);
                own.iter().any(|o| rest || count(o.at.row) <= space.len())
            });
            return if takes { Fits::Yes } else { Fits::No };
        }
        let (items, whole) = match wanted {
            Ty::Inst(own) if own.kind() == "i" => {
                (own.decl.at(3).list(), own.decl.at(2).list().is_empty())
            }
            Ty::Inst(own) => (own.decl.at(5).list(), false),
            Ty::Row(at) if at.row.at(0) == "o" => (at.row.at(1).list(), true),
            Ty::Row(at) if at.row.at(0) == "u" => {
                return match ty {
                    Ty::Row(own) if matches!(own.row.at(0).as_str(), Some("u" | "al")) => {
                        Fits::Maybe
                    }
                    _ => Fits::No,
                };
            }
            _ => return Fits::Maybe,
        };
        // Members of a value that is written out are all known.
        let closed = match ty {
            Ty::Row(at) if at.row.at(0) == "o" => at.row.at(2).list().is_empty(),
            Ty::Inst(own) => !is_lib(own.file),
            Ty::Row(_) | Ty::Methods(_) | Ty::Functions(..) => true,
            _ => false,
        };
        let mut all = if whole { Fits::Yes } else { Fits::Maybe };
        for item in items.iter().take(40) {
            let Some(name) = item.at(0).as_str() else {
                continue;
            };
            if flags(item) & STATIC != 0 || matches!(name, "constructor" | "()" | "[]") {
                continue;
            }
            let Some(found) = self.members(ty, name, depth) else {
                if flags(item) & OPTIONAL == 0 {
                    // A parent that is not known can have the member.
                    let sure = closed
                        && match ty {
                            Ty::Inst(own) => self.complete(own, depth),
                            _ => true,
                        };
                    if sure {
                        return Fits::No;
                    }
                    all = Fits::Maybe;
                }
                continue;
            };
            if flags(item) & METHOD != 0 {
                continue;
            }
            let given = found.first().and_then(|f| self.type_of(f, depth));
            let asked = self.member_type(wanted, name, depth);
            let one = match (given, asked) {
                (Some(Ty::Null), _) if flags(item) & OPTIONAL != 0 => Fits::Yes,
                (Some(given), Some(asked)) => self.fits(&given, &asked, depth),
                _ => Fits::Maybe,
            };
            match one {
                Fits::No => return Fits::No,
                Fits::Maybe => all = Fits::Maybe,
                Fits::Yes => {}
            }
        }
        // A literal has no members that are not asked for.
        if let Ty::Row(at) = ty {
            if at.row.at(3).as_u64() == Some(1) && whole && !items.iter().any(|i| i.at(0) == "[]") {
                let extra = at
                    .row
                    .at(1)
                    .list()
                    .iter()
                    .any(|m| !items.iter().any(|i| i.at(0) == m.at(0)));
                if extra {
                    return Fits::No;
                }
            }
        }
        all
    }

    /// Whether all parents of a declaration are known.
    fn complete(&mut self, own: &Decl<'a>, depth: usize) -> bool {
        let mut pending = vec![own.clone()];
        let mut seen = 0;
        while let Some(at) = pending.pop() {
            seen += 1;
            if seen > 24 {
                return false;
            }
            match at.kind() {
                "c" => {
                    if number(at.decl.at(2)) != 0 {
                        match self.heir(&at, depth) {
                            Some(Ty::Class(parent)) => pending.push(parent),
                            _ => return false,
                        }
                    }
                }
                "i" => {
                    for ty in self.all(at.file, at.decl.at(2), &at.env, depth) {
                        match ty {
                            Some(Ty::Inst(parent)) => pending.push(parent),
                            _ => return false,
                        }
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

fn flags_of(item: Cell<'_>) -> u64 {
    item.at(1).as_u64().unwrap_or(0)
}

/// Row of the parameter that takes an argument, and the first place of a rest parameter.
fn parameter(function: Row<'_>, at: usize) -> Option<(usize, Option<usize>)> {
    let list = function.at(2).list();
    let last = list.len().checked_sub(1)?;
    if flags(list.at(last)) & REST != 0 && at >= last {
        return Some((number(list.at(last).at(1)), Some(last)));
    }
    Some((number(list.get(at)?.at(1)), None))
}

#[cfg(test)]
mod tests;
