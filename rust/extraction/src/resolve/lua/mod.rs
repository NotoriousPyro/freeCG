// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration of Lua or Luau a name means.
//!
//! `crate::lua` has bound each name to its variable. Here the tables behind the variables
//! are followed: through `require`, assignments, `setmetatable`, the results of functions,
//! types of Luau and annotations. A type that is written decides alone. Where nothing says
//! what a value is, there is no link.

mod modules;

use super::{list, Hit};
use crate::files::{FastMap, FastSet, Files};
use crate::value::Value;
pub(crate) use modules::annotate;
use modules::Modules;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Steps from a name to its declaration.
const DEPTH: usize = 60;
/// Steps that one question can take.
const STEPS: usize = 20_000;
/// Values that one expression can have.
const VALUES: usize = 24;

/// A variable, with the fields below it that something is assigned to.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key<'a> {
    root: Root<'a>,
    path: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Root<'a> {
    Local(u32, u32),
    Global(&'a str),
}

#[derive(Default)]
struct Slot<'a> {
    sets: FastMap<&'a str, Vec<(u32, &'a Value)>>,
    /// Metatables as file and row.
    metas: Vec<(u32, u32)>,
    /// Variables whose metatable has this one as `__index`.
    instances: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Val {
    /// A variable: what is assigned to its fields, and its values.
    Slot(u32, u32),
    /// Only what is assigned to the fields.
    Fields(u32),
    Table(u32, u32, u32),
    Function(u32, u32, u32),
    Type(u32, u32, u32),
    Class(u32, u32),
    /// A value and its metatable.
    With(u32),
    Nothing,
}

type Vals = Rc<Vec<Val>>;
type Members<'a> = FastMap<(Val, &'a str), Rc<Vec<Found>>>;
/// Items that are meant by their position.
type Numbered<T> = (FastMap<T, u32>, Vec<T>);

/// What the parameters and type parameters of a call stand for.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Env<'a> {
    file: u32,
    function: u32,
    args: Vec<Vals>,
    this: Vals,
    names: Vec<(&'a str, Vals)>,
}

/// A declaration that a name can mean.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Found {
    file: u32,
    node: Option<u32>,
    row: u32,
    ty: u32,
    env: u32,
    /// `self.a = self`: the value is the table itself.
    same: bool,
}

struct Source<'a> {
    path: &'a str,
    nodes: &'a Value,
    facts: &'a Value,
}

pub(super) struct Index<'a> {
    list: Vec<Source<'a>>,
    known: FastMap<&'a str, u32>,
    modules: Modules<'a>,
    globals: FastMap<&'a str, Vec<(u32, &'a Value)>>,
    classes: Vec<Vec<(u32, &'a Value)>>,
    class_names: FastMap<&'a str, u32>,
    keys: RefCell<FastMap<Key<'a>, u32>>,
    slots: RefCell<Vec<(Key<'a>, Slot<'a>)>>,
    envs: RefCell<Numbered<Rc<Env<'a>>>>,
    withs: RefCell<Numbered<(Val, Val)>>,
    memo: RefCell<FastMap<(u32, u32, u32), Vals>>,
    /// Results that a cycle has cut, for one question.
    partial: RefCell<FastMap<(u32, u32, u32), Vals>>,
    busy: RefCell<FastSet<(u32, u32, u32)>>,
    cut: Cell<bool>,
    depth: Cell<usize>,
    /// Steps that are left for one question.
    steps: Cell<usize>,
    seeking: RefCell<FastSet<(Val, &'a str)>>,
    fields: RefCell<Members<'a>>,
    partial_fields: RefCell<Members<'a>>,
    depends: RefCell<FastMap<(u32, u32), bool>>,
    none: Vals,
}

fn int(value: &Value) -> u32 {
    value.as_u64().unwrap_or_default() as u32
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn add(out: &mut Vec<Val>, more: impl IntoIterator<Item = Val>) {
    for val in more {
        if out.len() < VALUES && !out.contains(&val) {
            out.push(val);
        }
    }
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            list: Vec::new(),
            known: FastMap::default(),
            modules: Modules::new(files),
            globals: FastMap::default(),
            classes: Vec::new(),
            class_names: FastMap::default(),
            keys: RefCell::default(),
            slots: RefCell::default(),
            envs: RefCell::default(),
            withs: RefCell::default(),
            memo: RefCell::default(),
            partial: RefCell::default(),
            busy: RefCell::default(),
            cut: Cell::new(false),
            depth: Cell::new(0),
            steps: Cell::new(STEPS),
            seeking: RefCell::default(),
            fields: RefCell::default(),
            partial_fields: RefCell::default(),
            depends: RefCell::default(),
            none: Rc::default(),
        };
        for (path, file) in files.iter() {
            let facts = &file["lua"];
            if !facts.is_object() {
                continue;
            }
            let at = index.list.len() as u32;
            index.known.insert(path, at);
            index.list.push(Source {
                path,
                nodes: &file["nodes"],
                facts,
            });
            for global in list(&facts["globals"]) {
                let all = index.globals.entry(text(&global[0])).or_default();
                all.push((at, global));
            }
            for class in list(&facts["classes"]) {
                let next = index.classes.len() as u32;
                let id = *index.class_names.entry(text(&class[0])).or_insert(next);
                if id == next {
                    index.classes.push(Vec::new());
                }
                index.classes[id as usize].push((at, class));
            }
        }
        {
            let mut envs = index.envs.borrow_mut();
            let none = Rc::new(Env {
                file: u32::MAX,
                function: u32::MAX,
                args: Vec::new(),
                this: Rc::default(),
                names: Vec::new(),
            });
            envs.0.insert(none.clone(), 0);
            envs.1.push(none);
        }
        for file in 0..index.list.len() as u32 {
            let facts = index.facts(file);
            for set in list(&facts["sets"]) {
                if let Some(slot) = index.slot_of(file, int(&set[0])) {
                    let mut slots = index.slots.borrow_mut();
                    let sets = &mut slots[slot as usize].1.sets;
                    sets.entry(text(&set[1])).or_default().push((file, set));
                }
            }
            for meta in list(&facts["metas"]) {
                if let Some(slot) = index.slot_of(file, int(&meta[0])) {
                    let mut slots = index.slots.borrow_mut();
                    slots[slot as usize].1.metas.push((file, int(&meta[1])));
                }
            }
        }
        for file in 0..index.list.len() as u32 {
            index.find_instances(file);
        }
        index
    }

    fn facts(&self, file: u32) -> &'a Value {
        self.list[file as usize].facts
    }

    fn row(&self, file: u32, row: u32) -> &'a Value {
        &self.facts(file)["rows"][row as usize]
    }

    fn local(&self, file: u32, local: u32) -> &'a Value {
        &self.facts(file)["locals"][local as usize]
    }

    /// `local self = setmetatable({}, Class)` makes `self` an instance.
    fn find_instances(&self, file: u32) {
        for (at, local) in list(&self.facts(file)["locals"]).enumerate() {
            for init in list(&local[2]) {
                let row = self.row(file, int(init));
                if row[0] != "c" || self.builtin(file, int(&row[1])) != Some("setmetatable") {
                    continue;
                }
                let meta = int(&row[2][1]);
                let mut classes = vec![meta];
                let own = self.row(file, meta);
                if own[0] == "t" {
                    let table = &self.facts(file)["tables"][int(&own[1]) as usize];
                    let index = list(&table[0]).filter(|f| f[0] == "__index");
                    classes = index.map(|f| int(&f[1])).collect();
                }
                for class in classes {
                    let Some(class) = self.slot_of(file, class) else {
                        continue;
                    };
                    let own = self.slot(Key {
                        root: Root::Local(file, at as u32),
                        path: String::new(),
                    });
                    if own != class {
                        self.slots.borrow_mut()[class as usize]
                            .1
                            .instances
                            .push(own);
                    }
                }
            }
        }
    }

    fn slot(&self, key: Key<'a>) -> u32 {
        if let Some(at) = self.keys.borrow().get(&key) {
            return *at;
        }
        let mut slots = self.slots.borrow_mut();
        slots.push((key.clone(), Slot::default()));
        let at = slots.len() as u32 - 1;
        self.keys.borrow_mut().insert(key, at);
        at
    }

    fn slot_of(&self, file: u32, row: u32) -> Option<u32> {
        Some(self.slot(self.key(file, row, 0)?))
    }

    /// The variable that an expression is a field of. Another name for it does not count.
    fn key(&self, file: u32, row: u32, depth: usize) -> Option<Key<'a>> {
        let own = self.row(file, row);
        if depth > 20 {
            return None;
        }
        match own[0].as_str()? {
            "l" => {
                let at = int(&own[1]);
                let local = self.local(file, at);
                let inits = local[2].as_array().map_or(&[][..], Vec::as_slice);
                if let ([init], true) = (inits, int(&local[1]) == 0 && !local[3].is_array()) {
                    let row = self.row(file, int(init));
                    let same = matches!(row[0].as_str(), Some("l" | "i" | "g"));
                    if same {
                        if let Some(key) = self.key(file, int(init), depth + 1) {
                            return Some(key);
                        }
                    }
                }
                Some(Key {
                    root: Root::Local(file, at),
                    path: String::new(),
                })
            }
            "g" => Some(Key {
                root: Root::Global(own[1].as_str()?),
                path: String::new(),
            }),
            "i" => {
                let mut key = self.key(file, int(&own[1]), depth + 1)?;
                key.path.push('.');
                key.path.push_str(own[2].as_str()?);
                Some(key)
            }
            "a" => self.key(file, int(&own[1]), depth + 1),
            _ => None,
        }
    }

    fn env(&self, env: Env<'a>) -> u32 {
        let mut envs = self.envs.borrow_mut();
        if let Some(at) = envs.0.get(&env) {
            return *at;
        }
        let env = Rc::new(env);
        let at = envs.1.len() as u32;
        envs.0.insert(env.clone(), at);
        envs.1.push(env);
        at
    }

    fn env_at(&self, at: u32) -> Rc<Env<'a>> {
        self.envs.borrow().1[at as usize].clone()
    }

    fn with(&self, value: Val, meta: Val) -> Val {
        let mut withs = self.withs.borrow_mut();
        if let Some(at) = withs.0.get(&(value, meta)) {
            return Val::With(*at);
        }
        let at = withs.1.len() as u32;
        withs.0.insert((value, meta), at);
        withs.1.push((value, meta));
        Val::With(at)
    }

    /// Run one step deeper, or not at all.
    fn deeper<T: Default>(&self, run: impl FnOnce() -> T) -> T {
        self.steps.set(self.steps.get().saturating_sub(1));
        if self.depth.get() >= DEPTH || self.steps.get() == 0 {
            self.cut.set(true);
            return T::default();
        }
        self.depth.set(self.depth.get() + 1);
        let result = run();
        self.depth.set(self.depth.get() - 1);
        result
    }

    /// What an expression can be.
    fn eval(&self, file: u32, row: u32, env: u32) -> Vals {
        if row == 0 {
            return self.none.clone();
        }
        let key = (file, row, env);
        if let Some(known) = self.memo.borrow().get(&key) {
            return known.clone();
        }
        if let Some(known) = self.partial.borrow().get(&key) {
            self.cut.set(true);
            return known.clone();
        }
        if !self.busy.borrow_mut().insert(key) {
            self.cut.set(true);
            return self.none.clone();
        }
        let before = self.cut.replace(false);
        let found = Rc::new(self.deeper(|| self.compute(file, row, env)));
        self.busy.borrow_mut().remove(&key);
        if self.cut.get() {
            self.partial.borrow_mut().insert(key, found.clone());
        } else {
            self.memo.borrow_mut().insert(key, found.clone());
        }
        self.cut.set(before || self.cut.get());
        found
    }

    fn compute(&self, file: u32, row: u32, env: u32) -> Vec<Val> {
        let own = self.row(file, row);
        let mut out = Vec::new();
        match own[0].as_str().unwrap_or_default() {
            "l" => {
                let local = self.local(file, int(&own[1]));
                let given = self.env_at(env);
                if given.file == file {
                    let place = &local[3];
                    if place.is_array() && int(&place[0]) == given.function {
                        if let Some(arg) = given.args.get(int(&place[1]) as usize) {
                            if !arg.is_empty() && int(&local[1]) == 0 {
                                return self.given(file, own, local, arg, env);
                            }
                        }
                    }
                    let functions = &self.facts(file)["functions"];
                    if local[4] == true
                        && functions
                            .get(given.function as usize)
                            .is_some_and(|f| f[2] == own[1])
                        && !given.this.is_empty()
                    {
                        return given.this.to_vec();
                    }
                }
                let slot = self.slot(Key {
                    root: Root::Local(file, int(&own[1])),
                    path: String::new(),
                });
                out.push(Val::Slot(slot, env));
                // Fields can be assigned through the variable that this is a name for.
                if let Some(same) = self.slot_of(file, row).filter(|s| *s != slot) {
                    out.push(Val::Fields(same));
                }
            }
            "g" => {
                let name = text(&own[1]);
                if !self.standard(name) {
                    let slot = self.slot(Key {
                        root: Root::Global(name),
                        path: String::new(),
                    });
                    out.push(Val::Slot(slot, 0));
                }
            }
            "i" => {
                let name = text(&own[2]);
                for found in self.members(file, int(&own[1]), name, env) {
                    add(&mut out, self.values_of(found));
                }
                let mut below = Vec::new();
                for val in self.eval(file, int(&own[1]), env).iter() {
                    self.below(*val, name, &mut below, 0);
                }
                below.extend(out);
                out = Vec::new();
                add(&mut out, below);
            }
            "e" => {
                for val in self.eval(file, int(&own[1]), env).iter() {
                    add(&mut out, self.elements(*val));
                }
            }
            "c" => return self.call(file, own, env, 0),
            "m" => return self.method(file, own, env, 0),
            "f" => out.push(Val::Function(file, int(&own[1]), env)),
            "t" => out.push(Val::Table(file, int(&own[1]), env)),
            "o" => {
                for row in list(&own[1]) {
                    add(&mut out, self.eval(file, int(row), env).iter().copied());
                }
            }
            "a" => out.push(Val::Type(file, int(&own[2]), env)),
            "n" => {
                let call = self.row(file, int(&own[1]));
                let nth = int(&own[2]);
                return match call[0].as_str() {
                    Some("c") => self.call(file, call, env, nth),
                    Some("m") => self.method(file, call, env, nth),
                    _ => out,
                };
            }
            "p" => return self.each(file, int(&own[1]), env, int(&own[2])),
            _ => {}
        }
        out
    }

    /// A parameter with the argument of a call, after what the function does with it.
    fn given(&self, file: u32, own: &Value, local: &'a Value, arg: &Vals, env: u32) -> Vec<Val> {
        let slot = self.slot(Key {
            root: Root::Local(file, int(&own[1])),
            path: String::new(),
        });
        let metas = self.metas(Val::Slot(slot, env));
        let mut out = Vec::new();
        for init in list(&local[2]) {
            add(&mut out, self.eval(file, int(init), env).iter().copied());
        }
        for val in arg.iter() {
            if metas.is_empty() {
                add(&mut out, [*val]);
            }
            add(&mut out, metas.iter().map(|meta| self.with(*val, *meta)));
        }
        out
    }

    /// The variable for a field of a variable, if something is assigned below it.
    fn below(&self, val: Val, name: &str, out: &mut Vec<Val>, depth: usize) {
        if let Val::Slot(slot, _) | Val::Fields(slot) = val {
            let mut key = self.slots.borrow()[slot as usize].0.clone();
            key.path.push('.');
            key.path.push_str(name);
            let found = self.keys.borrow().get(&key).copied();
            let found = found.filter(|slot| {
                let slots = self.slots.borrow();
                let slot = &slots[*slot as usize].1;
                !slot.sets.is_empty() || !slot.metas.is_empty()
            });
            out.extend(found.map(Val::Fields));
        }
        if depth < 4 && matches!(val, Val::Slot(..) | Val::With(_)) {
            for val in self.open(val) {
                self.below(val, name, out, depth + 1);
            }
        }
    }

    /// The types that the code around a function or table expects.
    fn expected(&self, file: u32, context: &'a Value) -> Vec<Val> {
        self.deeper(|| {
            let mut out = Vec::new();
            match context[0].as_str().unwrap_or_default() {
                "y" => out.push(Val::Type(file, int(&context[1]), 0)),
                "t" => {
                    let table = &self.facts(file)["tables"][int(&context[1]) as usize];
                    let Some(name) = context[2].as_str() else {
                        return out;
                    };
                    for val in self.expected(file, &table[2]) {
                        for found in self.fields(val, name) {
                            add(&mut out, self.values_of(found));
                        }
                    }
                }
                "e" => {
                    let table = &self.facts(file)["tables"][int(&context[1]) as usize];
                    for val in self.expected(file, &table[2]) {
                        add(&mut out, self.elements(val));
                    }
                }
                "i" => {
                    let row = int(&context[1]);
                    let Some(name) = context[2].as_str() else {
                        return out;
                    };
                    for found in self.members(file, row, name, 0) {
                        if found.ty > 0 {
                            add(&mut out, self.values_of(found));
                        }
                    }
                }
                "a" => {
                    let place = int(&context[2]) as usize;
                    for val in self.eval(file, int(&context[1]), 0).iter() {
                        self.parameter(*val, place, context[3] == true, &mut out, 0);
                    }
                }
                _ => {}
            }
            out
        })
    }

    /// The written type of a parameter.
    fn parameter(&self, val: Val, place: usize, method: bool, out: &mut Vec<Val>, depth: usize) {
        match val {
            Val::Function(file, id, _) => {
                let function = &self.facts(file)["functions"][id as usize];
                // `function M.f(self, a)` has one more than `M:f(a)`.
                let own = function[2].is_u64();
                let place = place + usize::from(method && !own);
                if let Some(local) = function[1].get(place) {
                    let ty = int(&self.local(file, int(local))[1]);
                    add(out, (ty > 0).then_some(Val::Type(file, ty, 0)));
                }
            }
            Val::Type(file, ty, env) if self.facts(file)["types"][ty as usize][0] == "f" => {
                let own = &self.facts(file)["types"][ty as usize];
                let ty = int(&own[1][place + usize::from(method)]);
                add(out, (ty > 0).then_some(Val::Type(file, ty, env)));
            }
            _ if depth < 8 => {
                for val in self.open(val) {
                    self.parameter(val, place, method, out, depth + 1);
                }
            }
            _ => {}
        }
    }

    /// The name of a function that every program has.
    /// A function of Lua. One file that wraps `require` does not change what it gives.
    fn standard(&self, name: &str) -> bool {
        matches!(name, "require" | "setmetatable" | "assert" | "pcall")
            || !self.globals.contains_key(name)
    }

    fn builtin(&self, file: u32, row: u32) -> Option<&'a str> {
        let own = self.row(file, row);
        match own[0].as_str()? {
            "g" => own[1].as_str().filter(|n| self.standard(n)),
            "i" => {
                let base = self.builtin(file, int(&own[1]))?;
                Some(match (base, own[2].as_str()?) {
                    ("table", "freeze") => "table.freeze",
                    ("table", "clone") => "table.clone",
                    _ => return None,
                })
            }
            // `local setmetatable = setmetatable`
            "l" => {
                let local = self.local(file, int(&own[1]));
                match &local[2].as_array()?[..] {
                    [init] if int(&local[1]) == 0 => {
                        let init = self.row(file, int(init));
                        let name = init[1].as_str().filter(|_| init[0] == "g")?;
                        self.standard(name).then_some(name)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn call(&self, file: u32, own: &'a Value, env: u32, nth: u32) -> Vec<Val> {
        let args = &own[2];
        let arg = |at: usize| int(&args[at]);
        let same = |at: u32| self.eval(file, arg(at as usize), env).to_vec();
        match self.builtin(file, int(&own[1])) {
            Some("require") => {
                return match self.required(file, arg(0)) {
                    Some(module) if nth == 0 => self.returned(module),
                    _ => Vec::new(),
                }
            }
            Some("setmetatable") if nth == 0 => {
                let mut values = same(0);
                if values.is_empty() {
                    values.push(Val::Nothing);
                }
                let metas = self.eval(file, arg(1), env);
                let mut out = Vec::new();
                for value in values {
                    let with = metas.iter().map(|m| self.with(value, *m));
                    add(&mut out, with);
                    if metas.is_empty() {
                        add(&mut out, [value]);
                    }
                }
                return out;
            }
            Some("assert") => return same(nth),
            Some("table.freeze" | "table.clone") if nth == 0 => return same(0),
            Some("pcall") => {
                let Some(nth) = nth.checked_sub(1) else {
                    return Vec::new();
                };
                if self.builtin(file, arg(0)) == Some("require") {
                    let module = self.required(file, arg(1)).filter(|_| nth == 0);
                    return module.map_or_else(Vec::new, |m| self.returned(m));
                }
                let rest: Vec<u32> = list(args).skip(1).map(int).collect();
                let mut out = Vec::new();
                for val in self.eval(file, arg(0), env).iter() {
                    let found = self.apply(*val, file, &rest, env, &self.none, nth);
                    add(&mut out, found);
                }
                return out;
            }
            _ => {}
        }
        let args: Vec<u32> = list(args).map(int).collect();
        let mut out = Vec::new();
        for val in self.eval(file, int(&own[1]), env).iter() {
            add(
                &mut out,
                self.apply(*val, file, &args, env, &self.none, nth),
            );
        }
        out
    }

    fn method(&self, file: u32, own: &'a Value, env: u32, nth: u32) -> Vec<Val> {
        let name = text(&own[2]);
        let args: Vec<u32> = list(&own[3]).map(int).collect();
        let this = self.eval(file, int(&own[1]), env);
        let mut out = Vec::new();
        for found in self.members(file, int(&own[1]), name, env) {
            for val in self.values_of(found) {
                add(&mut out, self.apply(val, file, &args, env, &this, nth));
            }
        }
        out
    }

    /// The results of a function that a file calls with the given rows.
    fn apply(
        &self,
        val: Val,
        file: u32,
        args: &[u32],
        env: u32,
        this: &Vals,
        nth: u32,
    ) -> Vec<Val> {
        self.deeper(|| self.applied(val, file, args, env, this, nth))
    }

    fn applied(
        &self,
        val: Val,
        file: u32,
        args: &[u32],
        env: u32,
        this: &Vals,
        nth: u32,
    ) -> Vec<Val> {
        let mut out = Vec::new();
        match val {
            Val::Function(at, id, around) => {
                let function = &self.facts(at)["functions"][id as usize];
                let inner = self.enter(at, id, around, file, args, env, this);
                let results = &function[4];
                if results.as_array().is_some_and(|r| !r.is_empty()) {
                    let ty = int(&results[nth as usize]);
                    if ty > 0 {
                        out.push(Val::Type(at, ty, inner));
                    }
                    return out;
                }
                for rows in list(&function[3]) {
                    let rows = rows.as_array().map_or(&[][..], Vec::as_slice);
                    if let Some(row) = rows.get(nth as usize) {
                        add(&mut out, self.eval(at, int(row), inner).iter().copied());
                    } else if let Some(last) = rows.last() {
                        let call = self.row(at, int(last));
                        let nth = nth + 1 - rows.len() as u32;
                        match call[0].as_str() {
                            Some("c") => add(&mut out, self.call(at, call, inner, nth)),
                            Some("m") => add(&mut out, self.method(at, call, inner, nth)),
                            _ => {}
                        }
                    }
                }
            }
            Val::Type(at, ty, inner) => {
                let own = &self.facts(at)["types"][ty as usize];
                if own[0] == "f" {
                    let mut names = self.env_at(inner).names.clone();
                    let none = Rc::default();
                    self.bind(at, &own[1], file, args, env, this, &mut names);
                    let inner = self.named(names, this, &none);
                    let ty = int(&own[2][nth as usize]);
                    if ty > 0 {
                        out.push(Val::Type(at, ty, inner));
                    }
                } else {
                    for val in self.open(val) {
                        add(&mut out, self.apply(val, file, args, env, this, nth));
                    }
                }
            }
            Val::Slot(..) => {
                for val in self.open(val) {
                    add(&mut out, self.apply(val, file, args, env, this, nth));
                }
                if out.is_empty() {
                    for meta in self.metas(val) {
                        add(&mut out, self.called(meta, file, args, env, nth));
                    }
                }
            }
            Val::Fields(_) => {
                for meta in self.metas(val) {
                    add(&mut out, self.called(meta, file, args, env, nth));
                }
            }
            Val::With(at) => {
                let (_, meta) = self.withs.borrow().1[at as usize];
                out = self.called(meta, file, args, env, nth);
            }
            _ => {}
        }
        out
    }

    /// `__call` of a metatable. Its first parameter is the table.
    fn called(&self, meta: Val, file: u32, args: &[u32], env: u32, nth: u32) -> Vec<Val> {
        let mut out = Vec::new();
        let args: Vec<u32> = [0].into_iter().chain(args.iter().copied()).collect();
        for found in self.fields(meta, "__call") {
            for val in self.values_of(found) {
                add(&mut out, self.apply(val, file, &args, env, &self.none, nth));
            }
        }
        out
    }

    fn named(&self, mut names: Vec<(&'a str, Vals)>, this: &Vals, none: &Vals) -> u32 {
        if !this.is_empty() {
            names.push(("self", this.clone()));
        }
        if names.is_empty() {
            return 0;
        }
        self.env(Env {
            file: u32::MAX,
            function: u32::MAX,
            args: Vec::new(),
            this: none.clone(),
            names,
        })
    }

    /// The surroundings of the body of a function, if its results need them.
    #[allow(clippy::too_many_arguments)]
    fn enter(
        &self,
        at: u32,
        id: u32,
        around: u32,
        file: u32,
        args: &[u32],
        env: u32,
        this: &Vals,
    ) -> u32 {
        let function = &self.facts(at)["functions"][id as usize];
        let mut names = Vec::new();
        let generics = &function[5];
        let locals = list(&function[1]).map(|p| &self.local(at, int(p))[1]);
        let types = Value::from(locals.cloned().collect::<Vec<_>>());
        if list(generics).next().is_some() {
            self.bind(at, &types, file, args, env, this, &mut names);
        }
        if !self.depends(at, id) {
            if list(&function[4]).next().is_some() {
                return self.named(names, this, &self.none);
            }
            return around;
        }
        // The first parameter of `function M.f(self)` is what stands before `:`.
        let own = function[2].is_u64();
        let mut given: Vec<Vals> = args.iter().map(|a| self.eval(file, *a, env)).collect();
        if !own && !this.is_empty() {
            given.insert(0, this.clone());
        }
        let mut this = this.clone();
        if own && this.is_empty() && !given.is_empty() {
            this = given.remove(0);
        }
        if !this.is_empty() {
            names.push(("self", this.clone()));
        }
        self.env(Env {
            file: at,
            function: id,
            args: given,
            this,
            names,
        })
    }

    /// Bind type parameters by the arguments of a call.
    #[allow(clippy::too_many_arguments)]
    fn bind(
        &self,
        at: u32,
        types: &Value,
        file: u32,
        args: &[u32],
        env: u32,
        this: &Vals,
        names: &mut Vec<(&'a str, Vals)>,
    ) {
        let all = &self.facts(at)["types"];
        let mut types: Vec<u32> = list(types).map(int).collect();
        if !this.is_empty() && types.len() > args.len() {
            types.remove(0);
        }
        for (ty, arg) in types.into_iter().zip(args) {
            let own = &all[ty as usize];
            let (name, element) = match own[0].as_str() {
                Some("g") => (own[1].as_str(), false),
                Some("t") => {
                    let inner = &all[int(&own[2]) as usize];
                    (inner[1].as_str().filter(|_| inner[0] == "g"), true)
                }
                _ => continue,
            };
            let Some(name) = name.filter(|n| names.iter().all(|(own, _)| own != n)) else {
                continue;
            };
            let vals = self.eval(file, *arg, env);
            let vals = if element {
                let mut out = Vec::new();
                for val in vals.iter() {
                    add(&mut out, self.elements(*val));
                }
                Rc::new(out)
            } else {
                vals
            };
            if !vals.is_empty() {
                names.push((name, vals));
            }
        }
    }

    /// Whether what a function returns depends on its arguments.
    fn depends(&self, file: u32, id: u32) -> bool {
        if let Some(known) = self.depends.borrow().get(&(file, id)) {
            return *known;
        }
        let function = &self.facts(file)["functions"][id as usize];
        let mut seen = FastSet::default();
        let found = list(&function[4]).next().is_none()
            && list(&function[3])
                .flat_map(list)
                .any(|row| self.uses_argument(file, int(row), id, &mut seen));
        self.depends.borrow_mut().insert((file, id), found);
        found
    }

    fn uses_argument(&self, file: u32, row: u32, id: u32, seen: &mut FastSet<u32>) -> bool {
        if row == 0 || !seen.insert(row) || seen.len() > 400 {
            return false;
        }
        let own = self.row(file, row);
        let mut below = |rows: &mut dyn Iterator<Item = u32>| {
            let mut rows = rows;
            Iterator::any(&mut rows, |row| self.uses_argument(file, row, id, seen))
        };
        match own[0].as_str().unwrap_or_default() {
            "l" => {
                let local = self.local(file, int(&own[1]));
                let function = &self.facts(file)["functions"][id as usize];
                local[3].is_array() && int(&local[3][0]) == id
                    || function[2] == own[1]
                    || int(&local[1]) == 0 && below(&mut list(&local[2]).map(int))
            }
            "i" | "e" | "n" | "p" => below(&mut [int(&own[1])].into_iter()),
            "c" => below(&mut [int(&own[1])].into_iter().chain(list(&own[2]).map(int))),
            "m" => below(&mut [int(&own[1])].into_iter().chain(list(&own[3]).map(int))),
            "o" => below(&mut list(&own[1]).map(int)),
            "t" => {
                let table = &self.facts(file)["tables"][int(&own[1]) as usize];
                let fields = list(&table[0]).map(|f| int(&f[1]));
                below(&mut fields.chain(list(&table[1]).map(int)))
            }
            "f" => {
                let inner = &self.facts(file)["functions"][int(&own[1]) as usize];
                below(&mut list(&inner[3]).flat_map(list).map(int))
            }
            _ => false,
        }
    }

    /// Variable number `nth` of `for ... in row do`.
    fn each(&self, file: u32, row: u32, env: u32, nth: u32) -> Vec<Val> {
        let own = self.row(file, row);
        let mut out = Vec::new();
        if own[0] == "c" && matches!(self.builtin(file, int(&own[1])), Some("pairs" | "ipairs")) {
            if nth == 1 {
                for val in self.eval(file, int(&own[2][0]), env).iter() {
                    add(&mut out, self.elements(*val));
                }
            }
            return out;
        }
        for val in self.eval(file, row, env).iter() {
            add(&mut out, self.apply(*val, file, &[], env, &self.none, nth));
            if nth == 1 {
                add(&mut out, self.elements(*val));
            }
        }
        out
    }

    /// One step from a variable, a type or a class to what it stands for.
    fn open(&self, val: Val) -> Vec<Val> {
        let mut out = Vec::new();
        match val {
            Val::Slot(slot, env) => {
                let root = {
                    let slots = self.slots.borrow();
                    slots[slot as usize].0.root
                };
                match root {
                    Root::Local(file, at) => {
                        let local = self.local(file, at);
                        let ty = int(&local[1]);
                        if ty > 0 {
                            return vec![Val::Type(file, ty, env)];
                        }
                        for init in list(&local[2]) {
                            add(&mut out, self.eval(file, int(init), env).iter().copied());
                        }
                        if let (true, Some(function)) = (out.is_empty(), local[3][0].as_u64()) {
                            let place = int(&local[3][1]) as usize;
                            let context = &self.facts(file)["functions"][function as usize][7];
                            for val in self.expected(file, context) {
                                self.parameter(val, place, false, &mut out, 0);
                            }
                        }
                    }
                    Root::Global(name) => {
                        for (file, global) in self.globals.get(name).into_iter().flatten() {
                            let ty = int(&global[3]);
                            if ty > 0 {
                                add(&mut out, [Val::Type(*file, ty, 0)]);
                            }
                            let row = int(&global[1]);
                            add(&mut out, self.eval(*file, row, 0).iter().copied());
                        }
                    }
                }
            }
            Val::Type(file, ty, env) => {
                let own = &self.facts(file)["types"][ty as usize];
                match own[0].as_str().unwrap_or_default() {
                    "u" | "x" => {
                        let all = list(&own[1]).map(|t| Val::Type(file, int(t), env));
                        add(&mut out, all);
                    }
                    "y" => out = self.eval(file, int(&own[1]), env).to_vec(),
                    "g" => {
                        let name = text(&own[1]);
                        let env = self.env_at(env);
                        let found = env.names.iter().rfind(|(n, _)| *n == name);
                        if let Some((_, vals)) = found {
                            out = vals.to_vec();
                        }
                    }
                    "n" => {
                        if let Some(alias) = self.alias(file, text(&own[1])) {
                            add(&mut out, self.instance(file, alias, &own[2], file, env));
                        } else if let Some(class) = self.class_names.get(text(&own[1])) {
                            out.push(Val::Class(*class, 0));
                        } else if let ("setmetatable", [value, meta]) = (
                            text(&own[1]),
                            own[2].as_array().map_or(&[][..], Vec::as_slice),
                        ) {
                            let value = Val::Type(file, int(value), env);
                            out.push(self.with(value, Val::Type(file, int(meta), env)));
                        }
                    }
                    "q" => {
                        if let Some((at, alias)) = self.module_alias(file, own) {
                            add(&mut out, self.instance(at, alias, &own[3], file, env));
                        }
                    }
                    "d" => {
                        if let Some(class) = self.class_names.get(text(&own[1])) {
                            let (at, first) = self.classes[*class as usize][0];
                            let names = &first[6];
                            let args = self.arguments(names, &own[2], file, env);
                            let _ = at;
                            out.push(Val::Class(*class, args));
                        }
                    }
                    _ => {}
                }
            }
            Val::Class(class, env) => {
                for (file, class) in &self.classes[class as usize] {
                    let alias = int(&class[4]);
                    if alias > 0 {
                        add(&mut out, [Val::Type(*file, alias, env)]);
                    }
                }
            }
            Val::With(at) => out.push(self.withs.borrow().1[at as usize].0),
            _ => {}
        }
        out
    }

    fn alias(&self, file: u32, name: &str) -> Option<&'a Value> {
        list(&self.facts(file)["aliases"]).find(|a| a[0] == name)
    }

    fn module_alias(&self, file: u32, own: &'a Value) -> Option<(u32, &'a Value)> {
        let module = self.module_of(file, int(&own[1]))?;
        Some((module, self.alias(module, own[2].as_str()?)?))
    }

    /// The file behind `local A = require(...)`.
    fn module_of(&self, file: u32, row: u32) -> Option<u32> {
        let own = self.row(file, row);
        match own[0].as_str()? {
            "l" => {
                let local = self.local(file, int(&own[1]));
                self.module_of(file, int(list(&local[2]).next()?))
            }
            "c" if self.builtin(file, int(&own[1])) == Some("require") => {
                self.required(file, int(&own[2][0]))
            }
            "a" => self.module_of(file, int(&own[1])),
            _ => None,
        }
    }

    fn instance(
        &self,
        at: u32,
        alias: &'a Value,
        args: &'a Value,
        file: u32,
        env: u32,
    ) -> Option<Val> {
        let ty = int(&alias[2]);
        let names = self.arguments(&alias[3], args, file, env);
        (ty > 0).then_some(Val::Type(at, ty, names))
    }

    /// The type parameters of a type with the given arguments.
    fn arguments(&self, names: &'a Value, args: &Value, file: u32, env: u32) -> u32 {
        let pairs = list(names).zip(list(args));
        let pairs = pairs.filter(|(_, ty)| int(ty) > 0);
        let names: Vec<_> = pairs
            .map(|(name, ty)| (text(name), Rc::new(vec![Val::Type(file, int(ty), env)])))
            .collect();
        // Types that contain themselves with other arguments would never end.
        if self.depth.get() > DEPTH / 2 {
            return 0;
        }
        self.named(names, &self.none, &self.none)
    }

    fn metas(&self, val: Val) -> Vec<Val> {
        let (Val::Slot(slot, _) | Val::Fields(slot)) = val else {
            return Vec::new();
        };
        let env = if let Val::Slot(_, env) = val { env } else { 0 };
        let rows = self.slots.borrow()[slot as usize].1.metas.clone();
        let mut out = Vec::new();
        for (file, row) in rows {
            add(&mut out, self.eval(file, row, env).iter().copied());
        }
        out
    }

    /// What an element of a list or map can be.
    fn elements(&self, val: Val) -> Vec<Val> {
        self.deeper(|| {
            let mut out = Vec::new();
            match val {
                Val::Table(file, table, env) => {
                    let own = &self.facts(file)["tables"][table as usize];
                    // An unknown key can only mean a field if all of them are alike.
                    let kind = |f: &Value| &self.row(file, int(&f[1]))[0];
                    let alike = list(&own[0]).all(|f| kind(f) == kind(&own[0][0]));
                    let fields = list(&own[0]).filter(|_| alike).map(|f| int(&f[1]));
                    for row in list(&own[1]).map(int).chain(fields) {
                        add(&mut out, self.eval(file, row, env).iter().copied());
                    }
                }
                Val::Type(file, ty, env) => {
                    let own = &self.facts(file)["types"][ty as usize];
                    if own[0] == "t" {
                        let element = int(&own[2]);
                        if element > 0 {
                            out.push(Val::Type(file, element, env));
                        }
                        return out;
                    }
                    for val in self.open(val) {
                        add(&mut out, self.elements(val));
                    }
                }
                Val::Class(class, env) => {
                    for (file, own) in &self.classes[class as usize] {
                        for field in list(&own[3]).filter(|f| f[0].is_null()) {
                            add(&mut out, [Val::Type(*file, int(&field[1]), env)]);
                        }
                    }
                    for val in self.open(val) {
                        add(&mut out, self.elements(val));
                    }
                }
                Val::Slot(..) | Val::With(_) => {
                    for val in self.open(val) {
                        add(&mut out, self.elements(val));
                    }
                }
                _ => {}
            }
            out
        })
    }

    fn values_of(&self, found: Found) -> Vec<Val> {
        if found.ty > 0 {
            return vec![Val::Type(found.file, found.ty, found.env)];
        }
        self.eval(found.file, found.row, found.env).to_vec()
    }

    /// The declarations of a field of an expression.
    fn members(&self, file: u32, row: u32, name: &'a str, env: u32) -> Vec<Found> {
        let mut out: Vec<Found> = Vec::new();
        for val in self.eval(file, row, env).iter() {
            for found in self.fields(*val, name) {
                if !out.contains(&found) {
                    out.push(found);
                }
            }
        }
        out
    }

    fn fields(&self, val: Val, name: &'a str) -> Vec<Found> {
        let key = (val, name);
        if let Some(known) = self.fields.borrow().get(&key) {
            return known.to_vec();
        }
        if let Some(known) = self.partial_fields.borrow().get(&key) {
            self.cut.set(true);
            return known.to_vec();
        }
        if !self.seeking.borrow_mut().insert(key) {
            self.cut.set(true);
            return Vec::new();
        }
        let before = self.cut.replace(false);
        let mut found = self.deeper(|| self.seek(val, name));
        let mut seen = FastSet::default();
        found.retain(|f| seen.insert(*f) && seen.len() <= VALUES);
        self.seeking.borrow_mut().remove(&key);
        let kept = Rc::new(found.clone());
        if self.cut.get() {
            self.partial_fields.borrow_mut().insert(key, kept);
        } else {
            self.fields.borrow_mut().insert(key, kept);
        }
        self.cut.set(before || self.cut.get());
        found
    }

    /// What is assigned to a field. A file that replaces a field of another one comes last.
    fn sets(&self, slot: u32, name: &str, env: u32) -> Vec<Found> {
        let slots = self.slots.borrow();
        let (key, slot) = &slots[slot as usize];
        let all = slot.sets.get(name).map_or(&[][..], Vec::as_slice);
        let home = |file: u32| match key.root {
            Root::Local(own, _) => own == file,
            Root::Global(name) => {
                let mut own = self.globals.get(name).into_iter().flatten();
                own.any(|(own, _)| *own == file)
            }
        };
        let own = all.iter().any(|(file, _)| home(*file));
        let sets = all.iter().filter(|(file, _)| !own || home(*file));
        sets.map(|(file, set)| Found {
            file: *file,
            node: set[3].as_u64().map(|n| n as u32),
            row: int(&set[2]),
            ty: int(&set[4]),
            env,
            same: set[0] == set[2],
        })
        .collect()
    }

    fn seek(&self, val: Val, name: &'a str) -> Vec<Found> {
        match val {
            Val::Slot(slot, env) => {
                let typed = {
                    let root = self.slots.borrow()[slot as usize].0.root;
                    matches!(root, Root::Local(file, at) if int(&self.local(file, at)[1]) > 0)
                };
                // What the type says goes before what is assigned.
                if typed {
                    for val in self.open(val) {
                        let found = self.fields(val, name);
                        if !found.is_empty() {
                            return found;
                        }
                    }
                }
                let mut found = self.sets(slot, name, env);
                if found.iter().any(|f| f.node.is_some()) {
                    return found;
                }
                for val in self.open(val) {
                    found.extend(self.fields(val, name));
                }
                if found.is_empty() {
                    for meta in self.metas(val) {
                        found.extend(self.indexed(meta, name));
                    }
                }
                if found.is_empty() {
                    found = self.of_instances(slot, name);
                }
                found
            }
            Val::Fields(slot) => {
                let mut found = self.sets(slot, name, 0);
                if found.is_empty() {
                    for meta in self.metas(val) {
                        found.extend(self.indexed(meta, name));
                    }
                }
                if found.is_empty() {
                    found = self.of_instances(slot, name);
                }
                found
            }
            Val::Table(file, table, env) => {
                let own = &self.facts(file)["tables"][table as usize];
                let fields = list(&own[0]).filter(|f| f[0] == name);
                fields
                    .map(|f| Found {
                        file,
                        node: f[2].as_u64().map(|n| n as u32),
                        row: int(&f[1]),
                        ty: int(&f[3]),
                        env,
                        same: false,
                    })
                    .collect()
            }
            Val::With(at) => {
                let (value, meta) = self.withs.borrow().1[at as usize];
                let mut found = self.own_fields(value, name, 0);
                if found.is_empty() {
                    found = self.indexed(meta, name);
                }
                if found.is_empty() {
                    found = self.fields(value, name);
                }
                found
            }
            Val::Type(file, ty, env) => {
                let own = &self.facts(file)["types"][ty as usize];
                if own[0] == "t" {
                    let fields = list(&own[1]).filter(|f| f[0] == name);
                    let mut types: Vec<_> = fields.map(|f| int(&f[1])).collect();
                    // A map has every name.
                    if types.is_empty() && int(&own[2]) > 0 {
                        types.push(int(&own[2]));
                    }
                    let found = types.into_iter().map(|ty| Found {
                        file,
                        node: None,
                        row: 0,
                        ty,
                        env,
                        same: false,
                    });
                    return found.collect();
                }
                let open = self.open(val);
                let all = open.into_iter().flat_map(|val| self.fields(val, name));
                all.collect()
            }
            Val::Class(class, env) => {
                let mut found = Vec::new();
                for (file, own) in &self.classes[class as usize] {
                    let fields = list(&own[3]).filter(|f| f[0] == name);
                    found.extend(fields.map(|f| Found {
                        file: *file,
                        node: None,
                        row: 0,
                        ty: int(&f[1]),
                        env,
                        same: false,
                    }));
                    for row in list(&own[5]).map(int) {
                        if let Some(slot) = self.slot_of(*file, row) {
                            found.extend(self.sets(slot, name, 0));
                        }
                        let own = self.row(*file, row);
                        // What the variable was made from comes after its own fields.
                        if own[0] == "l" && found.iter().all(|f| f.node.is_none()) {
                            let local = self.local(*file, int(&own[1]));
                            for init in list(&local[2]).map(int) {
                                for val in self.eval(*file, init, 0).iter() {
                                    found.extend(self.fields(*val, name));
                                }
                            }
                        }
                    }
                }
                for val in self.open(val) {
                    found.extend(self.fields(val, name));
                }
                if found.is_empty() {
                    for (file, own) in &self.classes[class as usize] {
                        for parent in list(&own[2]) {
                            found.extend(self.fields(Val::Type(*file, int(parent), env), name));
                        }
                        for row in list(&own[5]).map(int) {
                            if !found.is_empty() {
                                break;
                            }
                            if let Some(slot) = self.slot_of(*file, row) {
                                for meta in self.metas(Val::Fields(slot)) {
                                    found.extend(self.indexed(meta, name));
                                }
                                if found.is_empty() {
                                    found = self.of_instances(slot, name);
                                }
                            }
                        }
                    }
                }
                found
            }
            Val::Function(..) | Val::Nothing => Vec::new(),
        }
    }

    /// The fields without those of a metatable, which another one takes the place of.
    fn own_fields(&self, val: Val, name: &'a str, depth: usize) -> Vec<Found> {
        match val {
            Val::Slot(slot, env) => {
                let mut found = self.sets(slot, name, env);
                if found.is_empty() && depth < 8 {
                    for val in self.open(val) {
                        found.extend(self.own_fields(val, name, depth + 1));
                    }
                }
                found
            }
            Val::With(at) if depth < 8 => {
                let (value, _) = self.withs.borrow().1[at as usize];
                self.own_fields(value, name, depth + 1)
            }
            _ => self.fields(val, name),
        }
    }

    /// A field that `__index` of a metatable gives.
    fn indexed(&self, meta: Val, name: &'a str) -> Vec<Found> {
        let mut out = Vec::new();
        for found in self.fields(meta, "__index") {
            if found.same {
                out.extend(self.fields(meta, name));
                continue;
            }
            for val in self.values_of(found) {
                out.extend(self.fields(val, name));
            }
        }
        out
    }

    /// A field that only the constructor of a class sets.
    fn of_instances(&self, slot: u32, name: &'a str) -> Vec<Found> {
        let instances = self.slots.borrow()[slot as usize].1.instances.clone();
        let mut out = Vec::new();
        for slot in instances {
            out.extend(self.sets(slot, name, 0));
        }
        if out.is_empty() {
            for slot in self.slots.borrow()[slot as usize].1.instances.clone() {
                for val in self.open(Val::Slot(slot, 0)) {
                    let val = match val {
                        Val::With(at) => self.withs.borrow().1[at as usize].0,
                        other => other,
                    };
                    if let Val::Table(..) = val {
                        out.extend(self.fields(val, name));
                    }
                }
            }
        }
        out
    }

    fn required(&self, file: u32, row: u32) -> Option<u32> {
        let rows = &self.facts(file)["rows"];
        let locals = &self.facts(file)["locals"];
        let path = self.list[file as usize].path;
        let found = self.modules.required(path, rows, locals, row)?;
        self.known.get(found).copied()
    }

    /// What the file returns.
    fn returned(&self, file: u32) -> Vec<Val> {
        let main = &self.facts(file)["functions"][0];
        let mut out = Vec::new();
        for rows in list(&main[3]) {
            let row = rows.get(0).map_or(0, int);
            add(&mut out, self.eval(file, row, 0).iter().copied());
        }
        out
    }

    fn node(&self, file: u32, node: u32) -> &'a Value {
        &self.list[file as usize].nodes[node as usize]
    }

    /// The function behind a value, through the variables that hold it.
    fn function(&self, vals: &[Val]) -> Option<&'a Value> {
        let mut todo: Vec<Val> = vals.to_vec();
        let mut seen = FastSet::default();
        let mut found: Option<&'a Value> = None;
        while let Some(val) = todo.pop() {
            if !seen.insert(val) || seen.len() > 64 {
                continue;
            }
            match val {
                Val::Function(file, id, _) => {
                    let function = &self.facts(file)["functions"][id as usize];
                    let node = self.node(file, function[0].as_u64()? as u32);
                    if found.is_some_and(|known| !std::ptr::eq(known, node)) {
                        return None;
                    }
                    found = Some(node);
                }
                Val::Slot(..) => todo.extend(self.open(val)),
                _ => {}
            }
        }
        found
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        self.partial.borrow_mut().clear();
        self.partial_fields.borrow_mut().clear();
        self.steps.set(STEPS);
        self.cut.set(false);
        let file = *self.known.get(path)?;
        if let Some(ty) = site["type"].as_u64() {
            let own = &self.facts(file)["types"][ty as usize];
            return self.type_target(file, own).map(Hit::qualified);
        }
        let row = site["row"].as_u64()? as u32;
        if site["referenceKind"] == "imports" {
            let module = self.required(file, row)?;
            return Some(Hit::imported(self.node(module, 0)));
        }
        let own = self.row(file, row);
        let node = match own[0].as_str()? {
            "l" => {
                let local = self.local(file, int(&own[1]));
                match local[0].as_u64() {
                    Some(node) => self.node(file, node as u32),
                    None => self.function(&self.eval(file, row, 0))?,
                }
            }
            "g" => {
                let name = own[1].as_str().filter(|n| !self.standard(n))?;
                let all = self.globals.get(name)?;
                let nodes = all.iter().filter_map(|(file, global)| {
                    Some(self.node(*file, global[2].as_u64()? as u32))
                });
                super::unique(nodes)?
            }
            "i" => {
                let name = own[2].as_str()?;
                let all = self.members(file, int(&own[1]), name, 0);
                self.target(&all)?
            }
            _ => return None,
        };
        Some(Hit::qualified(node))
    }

    fn target(&self, all: &[Found]) -> Option<&'a Value> {
        let mut nodes = all.iter().filter_map(|f| Some((f.file, f.node?)));
        let Some((file, node)) = nodes.next() else {
            let mut vals = Vec::new();
            for found in all {
                add(&mut vals, self.values_of(*found));
            }
            return self.function(&vals);
        };
        // The branches of one file can each define the function.
        let first = self.node(file, node);
        nodes
            .all(|(other, node)| {
                other == file && self.node(file, node)["qualifiedName"] == first["qualifiedName"]
            })
            .then_some(first)
    }

    fn type_target(&self, file: u32, own: &'a Value) -> Option<&'a Value> {
        match own[0].as_str()? {
            "n" => {
                let alias = self.alias(file, own[1].as_str()?)?;
                Some(self.node(file, alias[1].as_u64()? as u32))
            }
            "q" => {
                let (at, alias) = self.module_alias(file, own)?;
                Some(self.node(at, alias[1].as_u64()? as u32))
            }
            "d" => {
                let class = self.class_names.get(own[1].as_str()?)?;
                let all = &self.classes[*class as usize];
                let near = all.iter().find(|(at, _)| *at == file);
                let (at, class) = near.unwrap_or(&all[0]);
                Some(self.node(*at, class[1].as_u64()? as u32))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
