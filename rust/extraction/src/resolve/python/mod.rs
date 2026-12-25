// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Python names, attributes and calls, followed through scopes and types.
//!
//! `facts` reads each file once and stores what reaches every use of a name.
//! `Index` finds modules, evaluates those rows and answers what a site names.
//! The declared or inferred type of a receiver selects the class, and the class
//! order selects the member. Whatever stays open is unresolved: several possible
//! declarations, values of unknown type and names from outside the snapshot.
//!
//! The reference resolver ranks nodes of the same name. Ranking only supplies
//! metadata here, when it agrees.

use super::{identifier, nodes, ranked, unique, Files, Hit, Names, Resolver};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

mod external;
pub(super) mod face;
mod facts;
pub(crate) use facts::annotate;

/// Limits nested evaluation, which uses the stack.
const MAX_NESTING: usize = 96;
/// Limits chains of star imports.
const MAX_STARS: usize = 8;
const MAX_UNION: usize = 12;

/// (file, row) or (file, definition) in the tables of `file["python"]`.
type Id = (usize, usize);

/// Values of type variables.
type Binding = Vec<(Id, Ty)>;

#[derive(Clone, Debug, PartialEq)]
enum Place {
    File(usize),
    /// A directory without `__init__.py`.
    Space(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    None,
    Module(Place),
    /// A module or name from outside, with its dotted name.
    Ext(String),
    /// The class itself, and an instance of it.
    Class(Id, Vec<Ty>),
    Inst(Id, Vec<Ty>),
    /// `self` and `cls`: the class or one derived from it.
    Me(Id),
    MeClass(Id),
    /// A function with the receiver that it is bound to.
    Func(Id, Option<Box<Ty>>),
    /// Instance of a builtin or typing class, see `external`.
    Of(&'static str, Vec<Ty>),
    /// Method of such an instance.
    Bound(Box<Ty>, String),
    Tuple(Vec<Ty>),
    Callable(Box<Ty>),
    /// A class given by the type of its instances.
    ClassOf(Box<Ty>),
    /// Function under `contextmanager`.
    Context(Box<Ty>),
    /// Type variable and its bound.
    Var(Id, Box<Ty>),
    Union(Vec<Ty>),
}

/// What a name declares.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Def(Id),
    File(usize),
}

#[derive(Clone, Debug)]
enum Base {
    Own(Id, Vec<Ty>),
    Other(Ty),
}

#[derive(Default)]
struct Arguments {
    positional: Vec<Ty>,
    keywords: Vec<(String, Ty)>,
    /// Has `*args` or `**kwargs`.
    open: bool,
}

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    node: Option<&'a Value>,
    nodes: HashMap<(u64, &'a str), Vec<&'a Value>>,
}

/// What the project declares.
#[derive(Default)]
pub(super) struct Tables<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    directories: BTreeSet<&'a str>,
}

/// What one thread found out.
#[derive(Default)]
pub(super) struct State {
    modules: RefCell<HashMap<(String, String), Option<Place>>>,
    orders: RefCell<HashMap<Id, Rc<Vec<Base>>>>,
    /// Those that hold only for the evaluation in progress, or are not done yet.
    draft_orders: RefCell<HashMap<Id, Rc<Vec<Base>>>>,
    /// Values, and types where the last part is set.
    known: RefCell<HashMap<(Id, bool), Ty>>,
    /// Answers that hold only for the evaluation in progress.
    draft: RefCell<HashMap<(Id, bool), Ty>>,
    active: RefCell<HashSet<(Id, bool)>>,
    nesting: Cell<usize>,
    /// Set when a limit or cycle cut an evaluation short.
    cut: Cell<bool>,
}

/// What a cycle cut short is a draft, so an answer depends only on where its evaluation
/// began and not on what was asked before. Only the limit is `ordered`.
pub(super) type Index<'a> = Resolver<Tables<'a>, State>;

impl super::State for State {
    type Kept = ();
    fn kept(self) {}
}

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else if name.is_empty() {
        directory.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

/// The possible types without the unknown ones. `None` only stands alone.
fn union(types: impl IntoIterator<Item = Ty>) -> Ty {
    let mut list: Vec<Ty> = Vec::new();
    let mut none = false;
    let mut push = |ty: Ty| match ty {
        Ty::Unknown => {}
        Ty::None => none = true,
        ty if list.contains(&ty) || list.len() >= MAX_UNION => {}
        ty => list.push(ty),
    };
    for ty in types {
        match ty {
            Ty::Union(inner) => inner.into_iter().for_each(&mut push),
            ty => push(ty),
        }
    }
    match (list.len(), none) {
        (0, true) => Ty::None,
        (0, false) => Ty::Unknown,
        (1, _) => list.remove(0),
        _ => Ty::Union(list),
    }
}

fn each(ty: &Ty) -> &[Ty] {
    match ty {
        Ty::Union(list) => list,
        ty => std::slice::from_ref(ty),
    }
}

/// Rebuild a type with some parts replaced.
fn map(ty: &Ty, change: &dyn Fn(&Ty) -> Option<Ty>) -> Ty {
    if let Some(new) = change(ty) {
        return new;
    }
    let list = |items: &[Ty]| items.iter().map(|t| map(t, change)).collect::<Vec<_>>();
    match ty {
        Ty::Class(id, items) => Ty::Class(*id, list(items)),
        Ty::Inst(id, items) => Ty::Inst(*id, list(items)),
        Ty::Of(name, items) => Ty::Of(name, list(items)),
        Ty::Tuple(items) => Ty::Tuple(list(items)),
        Ty::Callable(ty) => Ty::Callable(Box::new(map(ty, change))),
        Ty::ClassOf(ty) => class_of(&map(ty, change)),
        Ty::Union(items) => union(list(items)),
        ty => ty.clone(),
    }
}

fn apply(binding: &Binding, ty: &Ty) -> Ty {
    if binding.is_empty() {
        return ty.clone();
    }
    map(ty, &|ty| match ty {
        Ty::Var(id, _) => binding.iter().find(|b| b.0 == *id).map(|b| b.1.clone()),
        _ => None,
    })
}

/// Replace `Self` by the receiver.
fn adopt(ty: &Ty, receiver: &Ty) -> Ty {
    map(ty, &|ty| match ty {
        Ty::Me(_) | Ty::Of("Self", _) => Some(instance(receiver)),
        Ty::MeClass(_) => Some(class_of(&instance(receiver))),
        _ => None,
    })
}

fn has_variable(ty: &Ty) -> bool {
    let found = Cell::new(false);
    map(ty, &|ty| {
        found.set(found.get() || matches!(ty, Ty::Var(..)));
        None
    });
    found.get()
}

/// The type of what a class makes.
fn instance(class: &Ty) -> Ty {
    match class {
        Ty::Class(id, items) => Ty::Inst(*id, items.clone()),
        Ty::MeClass(id) => Ty::Me(*id),
        Ty::ClassOf(ty) => (**ty).clone(),
        Ty::Union(list) => union(list.iter().map(instance)),
        ty => ty.clone(),
    }
}

fn class_of(ty: &Ty) -> Ty {
    match ty {
        Ty::Inst(id, items) => Ty::Class(*id, items.clone()),
        Ty::Me(id) => Ty::MeClass(*id),
        Ty::Union(list) => union(list.iter().map(class_of)),
        Ty::Unknown | Ty::None => Ty::Unknown,
        ty => Ty::ClassOf(Box::new(ty.clone())),
    }
}

impl<'a> Index<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let mut index = Tables::default();
        for (path, file) in files {
            if !file["python"].is_object() {
                continue;
            }
            index.paths.insert(path, index.files.len());
            // No module can import a notebook, so its folder is no package.
            let mut parent = directory(path);
            while !crate::notebook::is(path) && index.directories.insert(parent) {
                parent = directory(parent);
            }
            let mut places: HashMap<_, Vec<_>> = HashMap::new();
            for node in nodes(file) {
                if let (Some(line), Some(name)) =
                    (node["startLine"].as_u64(), node["name"].as_str())
                {
                    if !matches!(node["kind"].as_str(), Some("import" | "file")) {
                        places.entry((line, name)).or_default().push(node);
                    }
                }
            }
            index.files.push(File {
                path,
                facts: &file["python"],
                node: unique(nodes(file).filter(|n| n["kind"] == "file")),
                nodes: places,
            });
        }
        Self::over(Arc::new(index))
    }

    fn row(&self, (file, row): Id) -> &'a Value {
        &self.files[file].facts["rows"][row]
    }

    fn def(&self, (file, def): Id) -> &'a Value {
        &self.files[file].facts["defs"][def]
    }

    // Modules

    fn at(&self, path: &str) -> Option<Place> {
        let package = join(path, "__init__.py");
        for candidate in [package, format!("{path}.py"), format!("{path}.pyw")] {
            if let Some(file) = self.paths.get(candidate.as_str()) {
                return Some(Place::File(*file));
            }
        }
        let space = !path.is_empty() && self.directories.contains(path);
        space.then(|| Place::Space(path.to_owned()))
    }

    fn package(&self, directory: &str) -> bool {
        self.paths
            .contains_key(join(directory, "__init__.py").as_str())
    }

    /// Absolute imports start where the importing file's outermost package
    /// lies, in a directory above it, or in `src` of one of these.
    fn module(&self, file: usize, name: &str) -> Option<Place> {
        let name: String = name.chars().filter(|c| !c.is_whitespace()).collect();
        let path = self.files[file].path;
        let here = directory(path);
        // A file does not find itself, so its answer is not that of its folder.
        let own = path.strip_suffix("/__init__.py").unwrap_or(path);
        let own = own.rsplit('/').next().unwrap_or(own);
        if own.split('.').next() == Some(name.as_str()) {
            return self.find_module(file, here, &name);
        }
        let key = (here.to_owned(), name);
        if let Some(found) = self.state.modules.borrow().get(&key) {
            return found.clone();
        }
        let found = self.find_module(file, here, &key.1);
        self.state.modules.borrow_mut().insert(key, found.clone());
        found
    }

    fn find_module(&self, file: usize, here: &str, name: &str) -> Option<Place> {
        let rest = name.trim_start_matches('.');
        let dots = name.len() - rest.len();
        if !rest.is_empty() && !rest.split('.').all(identifier) {
            return None;
        }
        let relative = rest.replace('.', "/");
        if dots > 0 {
            let mut base = here;
            for _ in 1..dots {
                if base.is_empty() {
                    return None;
                }
                base = directory(base);
            }
            let path = join(base, &relative);
            return self
                .at(&path)
                .or_else(|| rest.is_empty().then_some(Place::Space(path)));
        }
        let first = rest.split('.').next().unwrap_or_default();
        if rest.is_empty() || external::standard(first) {
            return None;
        }
        let mut found: Option<(Place, Place)> = None;
        let mut base = here;
        loop {
            // A module of a package is not importable by its bare name.
            let roots = [base.to_owned(), join(base, "src")];
            for root in roots.iter().filter(|r| !self.package(r)) {
                let Some(top) = self.at(&join(root, first)) else {
                    continue;
                };
                if top == Place::File(file) && rest == first {
                    continue;
                }
                let Some(place) = self.at(&join(root, &relative)) else {
                    // The first real package of that name hides the others.
                    if matches!(top, Place::File(_)) && found.is_none() {
                        return None;
                    }
                    continue;
                };
                match &found {
                    None => found = Some((top, place)),
                    // Real modules win over directories.
                    Some((Place::Space(_), _)) if matches!(top, Place::File(_)) => {
                        found = Some((top, place));
                    }
                    Some((Place::File(_), _)) if matches!(top, Place::Space(_)) => {}
                    Some((other, _)) if *other != top => return None,
                    Some(_) => {}
                }
            }
            if base.is_empty() {
                break;
            }
            base = directory(base);
        }
        found.map(|(_, place)| place)
    }

    fn submodule(&self, place: &Place, name: &str) -> Option<Place> {
        let base = match place {
            Place::Space(path) => path,
            Place::File(file) => self.files[*file].path.strip_suffix("__init__.py")?,
        };
        self.at(&join(base.trim_end_matches('/'), name))
    }

    /// Whether a star import takes the name.
    fn exports(&self, file: usize, name: &str) -> bool {
        match self.files[file].facts["all"].as_array() {
            Some(all) => all.iter().any(|n| n == name),
            None => !name.starts_with('_'),
        }
    }

    /// The row that a module name holds and the row of its annotation. The flag
    /// is set when an unknown star import can bind the name.
    fn global(
        &self,
        file: usize,
        name: &str,
        depth: usize,
    ) -> (Option<(usize, usize, usize)>, bool) {
        let facts = self.files[file].facts;
        let own = facts["names"]
            .get(name)
            .map(|n| (file, number(&n[0]), number(&n[1])));
        let mut open = false;
        let mut starred: Option<(usize, usize, usize)> = None;
        if depth < MAX_STARS {
            for star in rows(&facts["stars"]) {
                match self.module(file, text(&star[0])) {
                    Some(Place::File(from)) if from != file && self.exports(from, name) => {
                        let (found, unsure) = self.global(from, name, depth + 1);
                        open |= unsure;
                        if found.is_some() && own.is_some() {
                            return (None, true);
                        }
                        if starred.is_some() && found.is_some() && starred != found {
                            return (None, true);
                        }
                        starred = starred.or(found);
                    }
                    Some(_) => {}
                    None => open = true,
                }
            }
        }
        (own.or(starred), open)
    }

    /// What `module.name` is: a row, or a module below it.
    fn exported(&self, place: &Place, name: &str) -> Option<Result<(usize, usize, usize), Place>> {
        if let Place::File(file) = place {
            let (found, _) = self.global(*file, name, 0);
            if let Some((from, row, annotation)) = found {
                let import = self.row((from, row));
                // `from . import name` in the package itself names the module.
                let itself = import[0] == "M"
                    && import[2] == name
                    && self.module(from, text(&import[1])) == Some(Place::File(from));
                if !itself {
                    return Some(Ok((from, row, annotation)));
                }
            }
        }
        self.submodule(place, name).map(Err)
    }

    // Evaluation

    /// Forget the drafts if this is where an evaluation begins.
    fn begin(&self) -> usize {
        let state = &self.state;
        let depth = state.nesting.get();
        if depth == 0 {
            state.cut.set(false);
            state.draft.borrow_mut().clear();
            state.draft_orders.borrow_mut().clear();
        }
        depth
    }

    fn guarded(&self, id: Id, types: bool, run: impl FnOnce() -> Ty) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        let key = (id, types);
        let state = &self.state;
        let depth = self.begin();
        for known in [&state.known, &state.draft] {
            if let Some(found) = known.borrow().get(&key) {
                return found.clone();
            }
        }
        if depth >= MAX_NESTING {
            self.ordered.set(true);
        }
        if depth >= MAX_NESTING || !state.active.borrow_mut().insert(key) {
            state.cut.set(true);
            return Ty::Unknown;
        }
        state.nesting.set(depth + 1);
        let found = run();
        state.nesting.set(depth);
        state.active.borrow_mut().remove(&key);
        // A shortened answer depends on where evaluation began.
        let known = if state.cut.get() {
            &state.draft
        } else {
            &state.known
        };
        known.borrow_mut().insert(key, found.clone());
        found
    }

    fn eval(&self, id: Id) -> Ty {
        self.guarded(id, false, || self.compute(id))
    }

    /// Read a row as a type and return what its instances are.
    fn typed(&self, id: Id) -> Ty {
        self.guarded(id, true, || self.annotation(id))
    }

    /// A value, or the declared type where the value is not known.
    fn assigned(&self, value: Id, annotation: Id) -> Ty {
        let found = self.eval(value);
        if annotation.1 == 0 {
            return found;
        }
        let declared = self.typed(annotation);
        let alias = matches!(&declared, Ty::Of("TypeAlias", _));
        match (&found, &declared) {
            _ if alias => found,
            (Ty::Unknown | Ty::None, _) => declared,
            // Assignment narrows a declared class to the assigned one.
            (Ty::Inst(own, _), Ty::Inst(base, _)) if own == base => declared,
            (Ty::Inst(own, _), Ty::Union(list)) => {
                let same = |t: &&Ty| matches!(t, Ty::Inst(id, _) if id == own);
                list.iter().find(same).cloned().unwrap_or(found)
            }
            (Ty::Inst(..), _) => found,
            _ => declared,
        }
    }

    fn compute(&self, id: Id) -> Ty {
        let row = self.row(id);
        let at = |value: &Value| (id.0, number(value));
        let value = |value: &Value| self.eval(at(value));
        match text(&row[0]) {
            "0" => Ty::None,
            "U" => union(rows(row).skip(1).map(value)),
            "D" => self.definition((id.0, number(&row[1]))),
            "=" => self.assigned(at(&row[1]), at(&row[2])),
            "G" => match self.global(id.0, text(&row[1]), 0) {
                (Some(found), _) => self.held(found),
                (None, false) if external::builtin(text(&row[1])) => {
                    Ty::Ext(format!("builtins.{}", text(&row[1])))
                }
                _ => Ty::Unknown,
            },
            "M" => {
                let module = text(&row[1]);
                let Some(place) = self.module(id.0, module) else {
                    let name = text(&row[2]);
                    let dot = if name.is_empty() { "" } else { "." };
                    return Ty::Ext(format!("{module}{dot}{name}"));
                };
                match row[2].as_str() {
                    Some(name) => self.of_module(&place, name),
                    None => Ty::Module(place),
                }
            }
            "A" => self.attribute(&value(&row[1]), text(&row[2])),
            "C" => self.call(id.0, row),
            "S" => self.subscript(id, row),
            // A slice of a list is a list.
            "/" => match value(&row[1]) {
                Ty::Tuple(items) => Ty::Of("list", vec![union(items)]),
                ty @ Ty::Of(..) => ty,
                _ => Ty::Unknown,
            },
            "I" => self.element(&value(&row[1])),
            "E" => {
                let base = value(&row[1]);
                let nth = number(&row[2]);
                union(each(&base).iter().map(|ty| match ty {
                    Ty::Tuple(items) => items.get(nth).cloned().unwrap_or(Ty::Unknown),
                    ty => self.element(ty),
                }))
            }
            "W" => self.entered(&value(&row[1]), "__enter__"),
            "aw" => self.entered(&value(&row[1]), "__aenter__"),
            "a" => self.awaited(&value(&row[1])),
            // An exception that a handler caught.
            "X" => match value(&row[1]) {
                Ty::Tuple(items) => union(items.iter().map(instance)),
                ty @ (Ty::Class(..) | Ty::ClassOf(_)) => instance(&ty),
                _ => Ty::Unknown,
            },
            "O" => {
                let (left, right) = (value(&row[1]), value(&row[3]));
                match &left {
                    Ty::Inst(..) | Ty::Me(_) => {
                        self.result(&self.attribute(&left, text(&row[2])), &Arguments::default())
                    }
                    Ty::Of("list", _) if left == right => left,
                    _ => Ty::Unknown,
                }
            }
            "|" => union([value(&row[1]), value(&row[2])]),
            "L" => {
                let items = || rows(&row[2]).map(value).collect::<Vec<_>>();
                match text(&row[1]) {
                    "tuple" => Ty::Tuple(items()),
                    name => Ty::Of(external::canonical(name), items()),
                }
            }
            "constant" => Ty::Of("constant", vec![Ty::Ext(text(&row[1]).to_owned())]),
            // `yield` evaluates to what the caller sends.
            "Y" => match self.typed(at(&row[1])) {
                Ty::Of("list", items) => items.get(1).cloned().unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            },
            "P" => self.parameter((id.0, number(&row[1])), number(&row[2])),
            "V" => Ty::ClassOf(Box::new(Ty::Var(id, Box::new(self.typed(at(&row[2])))))),
            "K" => {
                let found = value(&row[2]);
                match (found, self.annotated(at(&row[1]))) {
                    (Ty::Unknown | Ty::None, Some(declared)) => declared,
                    (found, _) => found,
                }
            }
            "is" => self.narrowed(&value(&row[1]), &value(&row[2]), true, row[3] == true),
            "not" => self.narrowed(&value(&row[1]), &value(&row[2]), false, row[3] == true),
            // Only as a receiver, see `attribute_of`.
            "super" => self.parent(id.0, row),
            _ => Ty::Unknown,
        }
    }

    /// The value of a module name for other scopes.
    fn held(&self, (file, row, annotation): (usize, usize, usize)) -> Ty {
        if annotation != 0 {
            let declared = self.typed((file, annotation));
            if !matches!(declared, Ty::Of("TypeAlias", _)) {
                return declared;
            }
        }
        self.eval((file, row))
    }

    fn of_module(&self, place: &Place, name: &str) -> Ty {
        match self.exported(place, name) {
            Some(Ok(found)) => self.held(found),
            Some(Err(module)) => Ty::Module(module),
            None => Ty::Unknown,
        }
    }

    fn definition(&self, id: Id) -> Ty {
        let def = self.def(id);
        match text(&def["k"]) {
            "c" => Ty::Class(id, Vec::new()),
            "v" => self.assigned((id.0, number(&def["v"][0])), (id.0, number(&def["v"][1]))),
            _ => {
                let mut ty = Ty::Func(id, None);
                for row in rows(&def["d"]).collect::<Vec<_>>().into_iter().rev() {
                    let decorator = self.eval((id.0, number(row)));
                    ty = self.decorated(&decorator, ty);
                }
                ty
            }
        }
    }

    fn decorated(&self, decorator: &Ty, ty: Ty) -> Ty {
        match decorator {
            Ty::Ext(name) if name.ends_with("contextmanager") => Ty::Context(Box::new(ty)),
            Ty::Func(..) | Ty::Class(..) | Ty::Callable(_) => {
                let arguments = Arguments {
                    positional: vec![ty.clone()],
                    ..Arguments::default()
                };
                // Wrappers without a declared type keep the one they wrap.
                match self.result(decorator, &arguments) {
                    Ty::Unknown | Ty::None | Ty::Func(..) | Ty::Union(_) | Ty::Var(..) => ty,
                    Ty::Callable(result) if *result == Ty::Unknown => ty,
                    found => found,
                }
            }
            _ => ty,
        }
    }

    // Types

    fn annotation(&self, id: Id) -> Ty {
        let row = self.row(id);
        let at = |value: &Value| (id.0, number(value));
        let held = |(file, row, _): (usize, usize, usize)| self.typed((file, row));
        match text(&row[0]) {
            "|" => union([self.typed(at(&row[1])), self.typed(at(&row[2]))]),
            "0" => Ty::None,
            "=" => self.typed(at(&row[1])),
            "D" => {
                let def = self.def(at(&row[1]));
                match text(&def["k"]) {
                    "v" => self.typed(at(&def["v"][0])),
                    "c" => Ty::Inst(at(&row[1]), Vec::new()),
                    _ => Ty::Unknown,
                }
            }
            "U" => {
                let mut types = rows(row).skip(1).map(|r| self.typed(at(r)));
                let first = types.next().unwrap_or(Ty::Unknown);
                if types.all(|ty| ty == first) {
                    first
                } else {
                    Ty::Unknown
                }
            }
            "G" => match self.global(id.0, text(&row[1]), 0).0 {
                Some(found) => held(found),
                None => external::instance(&self.eval(id), Vec::new()),
            },
            "M" => match self.module(id.0, text(&row[1])) {
                Some(place) => match self.exported(&place, text(&row[2])) {
                    Some(Ok(found)) => held(found),
                    _ => Ty::Unknown,
                },
                None => external::instance(&self.eval(id), Vec::new()),
            },
            "A" => match self.eval(at(&row[1])) {
                Ty::Module(place) => match self.exported(&place, text(&row[2])) {
                    Some(Ok(found)) => held(found),
                    _ => Ty::Unknown,
                },
                _ => external::instance(&self.eval(id), Vec::new()),
            },
            "S" => {
                let items = || -> Vec<Ty> { rows(&row[2]).map(|r| self.typed(at(r))).collect() };
                match self.eval(at(&row[1])) {
                    Ty::Class(class, _) => Ty::Inst(class, items()),
                    Ty::Ext(name) => external::instance(&Ty::Ext(name), items()),
                    // An alias with parameters.
                    _ => match self.typed(at(&row[1])) {
                        ty if has_variable(&ty) => {
                            let mut variables = Vec::new();
                            self.variables(&ty, &mut variables);
                            apply(&variables.into_iter().zip(items()).collect(), &ty)
                        }
                        ty => ty,
                    },
                }
            }
            "C" => match self.eval(id) {
                // `NewType` and type variables.
                Ty::ClassOf(ty) => *ty,
                _ => Ty::Unknown,
            },
            "L" if row[1] == "literal" => self.eval(id),
            "L" => Ty::Unknown,
            _ => external::instance(&self.eval(id), Vec::new()),
        }
    }

    fn variables(&self, ty: &Ty, out: &mut Vec<Id>) {
        let found = RefCell::new(Vec::new());
        map(ty, &|ty| {
            if let Ty::Var(id, _) = ty {
                found.borrow_mut().push(*id);
            }
            None
        });
        for id in found.into_inner() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }

    /// Type variables of a class in the order of its arguments.
    fn generics(&self, class: Id) -> Vec<Id> {
        let def = self.def(class);
        let own: Vec<_> = rows(&def["g"]).map(|r| (class.0, number(r))).collect();
        if !own.is_empty() {
            return own;
        }
        let bases: Vec<_> = rows(&def["b"])
            .map(|r| self.typed((class.0, number(r))))
            .collect();
        let generic = bases
            .iter()
            .find(|t| matches!(t, Ty::Of("Generic", items) if !items.is_empty()));
        let mut result = Vec::new();
        match generic {
            Some(ty) => self.variables(ty, &mut result),
            None => bases.iter().for_each(|ty| self.variables(ty, &mut result)),
        }
        result
    }

    /// The class and its bases in the order that members are searched.
    fn order(&self, class: Id) -> Rc<Vec<Base>> {
        let state = &self.state;
        let depth = self.begin();
        if let Some(found) = state.orders.borrow().get(&class) {
            return found.clone();
        }
        if let Some(found) = state.draft_orders.borrow().get(&class) {
            state.cut.set(true);
            return found.clone();
        }
        state.nesting.set(depth + 1);
        // A class that inherits from itself has no further bases.
        let own: Vec<_> = self
            .generics(class)
            .into_iter()
            .map(|id| Ty::Var(id, Box::new(Ty::Unknown)))
            .collect();
        let start = Rc::new(vec![Base::Own(class, own.clone())]);
        state.draft_orders.borrow_mut().insert(class, start);
        let mut lists: Vec<Vec<Base>> = Vec::new();
        let mut direct = Vec::new();
        for row in rows(&self.def(class)["b"]) {
            let base = match self.typed((class.0, number(row))) {
                Ty::Inst(id, items) => {
                    let binding: Binding = self.generics(id).into_iter().zip(items).collect();
                    let order = self.order(id);
                    let inherited = order.iter().map(|base| match base {
                        Base::Own(id, items) => {
                            Base::Own(*id, items.iter().map(|t| apply(&binding, t)).collect())
                        }
                        Base::Other(ty) => Base::Other(apply(&binding, ty)),
                    });
                    let inherited: Vec<_> = inherited.collect();
                    let first = inherited[0].clone();
                    lists.push(inherited);
                    first
                }
                ty => {
                    lists.push(vec![Base::Other(ty.clone())]);
                    Base::Other(ty)
                }
            };
            direct.push(base);
        }
        lists.push(direct);
        let same = |a: &Base, b: &Base| match (a, b) {
            (Base::Own(a, _), Base::Own(b, _)) => a == b,
            (Base::Other(a), Base::Other(b)) => a == b && *a != Ty::Unknown,
            _ => false,
        };
        let mut result = vec![Base::Own(class, own)];
        loop {
            lists.retain(|l| !l.is_empty());
            let head = lists.iter().map(|l| &l[0]).find(|head| {
                !lists
                    .iter()
                    .any(|l| l[1..].iter().any(|other| same(head, other)))
            });
            // Without a consistent order Python refuses the class.
            let Some(head) = head.or(lists.first().map(|l| &l[0])).cloned() else {
                break;
            };
            for list in &mut lists {
                let unknown = |b: &Base| matches!(b, Base::Other(Ty::Unknown));
                if same(&list[0], &head) || unknown(&list[0]) && unknown(&head) {
                    list.remove(0);
                }
            }
            result.push(head);
        }
        let result = Rc::new(result);
        state.nesting.set(depth);
        if state.cut.get() {
            state
                .draft_orders
                .borrow_mut()
                .insert(class, result.clone());
        } else {
            state.draft_orders.borrow_mut().remove(&class);
            state.orders.borrow_mut().insert(class, result.clone());
        }
        result
    }

    fn derives(&self, class: Id, base: Id) -> bool {
        let order = self.order(class);
        let found = order
            .iter()
            .any(|b| matches!(b, Base::Own(id, _) if *id == base));
        found
    }

    /// Whether the class has a base outside, with a name if one is asked for.
    fn foreign(&self, class: Id, name: Option<&str>) -> bool {
        self.order(class).iter().any(|base| match base {
            Base::Other(ty) => match name {
                Some(name) => matches!(ty, Ty::Of("other", _)) && external::same(ty, name),
                None => !external::plain(ty),
            },
            Base::Own(..) => false,
        })
    }

    fn is_enum(&self, class: Id) -> bool {
        self.order(class)
            .iter()
            .any(|base| matches!(base, Base::Other(Ty::Of("Enum", _))))
    }

    /// The first class that has the member. An unknown base before it hides it.
    fn holder(&self, class: Id, name: &str, after: Option<Id>) -> Option<(Id, Vec<Ty>)> {
        let order = self.order(class);
        let skip = match after {
            Some(after) => {
                let own = |b: &Base| matches!(b, Base::Own(id, _) if *id == after);
                order.iter().position(own)? + 1
            }
            None => 0,
        };
        for base in &order[skip..] {
            match base {
                Base::Own(id, items) => {
                    let def = self.def(*id);
                    if ["m", "a", "i"]
                        .iter()
                        .any(|part| def[*part].get(name).is_some())
                    {
                        return Some((*id, items.clone()));
                    }
                }
                Base::Other(ty) if external::plain(ty) => {}
                Base::Other(_) => return None,
            }
        }
        None
    }

    /// The declared type of `self.name`, from the class or a base.
    fn annotated(&self, attribute: Id) -> Option<Ty> {
        let row = self.row(attribute);
        let name = text(&row[2]);
        match self.eval((attribute.0, number(&row[1]))) {
            Ty::Inst(id, _) | Ty::Me(id) => self.declared(id, name),
            _ => None,
        }
    }

    fn declared(&self, class: Id, name: &str) -> Option<Ty> {
        self.order(class).iter().find_map(|base| match base {
            Base::Own(id, items) => {
                let row = self.def(*id)["a"].get(name)?;
                let binding = self.generics(*id).into_iter().zip(items.clone()).collect();
                Some(apply(&binding, &self.typed((id.0, number(row)))))
            }
            Base::Other(_) => None,
        })
    }

    /// Class and type arguments of what has members.
    fn receiver(ty: &Ty) -> Option<(Id, &[Ty], bool)> {
        match ty {
            Ty::Class(id, items) => Some((*id, items, true)),
            Ty::Inst(id, items) => Some((*id, items, false)),
            Ty::Me(id) => Some((*id, &[], false)),
            Ty::MeClass(id) => Some((*id, &[], true)),
            _ => None,
        }
    }

    /// Reduce type variables to their bounds.
    fn bounded(ty: &Ty) -> Ty {
        match ty {
            Ty::Var(_, bound) => (**bound).clone(),
            Ty::ClassOf(inner) => match &**inner {
                Ty::Var(_, bound) => class_of(bound),
                _ => ty.clone(),
            },
            ty => ty.clone(),
        }
    }

    fn attribute(&self, ty: &Ty, name: &str) -> Ty {
        match ty {
            Ty::Union(list) => union(list.iter().map(|ty| self.attribute(ty, name))),
            Ty::Module(place) => self.of_module(place, name),
            Ty::Ext(base) => Ty::Ext(format!("{base}.{name}")),
            Ty::Var(..) | Ty::ClassOf(_) => match Self::bounded(ty) {
                Ty::Var(..) | Ty::ClassOf(_) => Ty::Unknown,
                ty => self.attribute(&ty, name),
            },
            Ty::Of("super", items) => {
                let [Ty::Class(after, _), receiver] = &items[..] else {
                    return Ty::Unknown;
                };
                self.member(receiver, name, Some(*after))
            }
            Ty::Of(..) => Ty::Bound(Box::new(ty.clone()), name.to_owned()),
            _ if name == "__class__" => class_of(ty),
            _ => self.member(ty, name, None),
        }
    }

    fn member(&self, ty: &Ty, name: &str, after: Option<Id>) -> Ty {
        let Some((class, arguments, itself)) = Self::receiver(ty) else {
            return Ty::Unknown;
        };
        let Some((owner, items)) = self.holder(class, name, after) else {
            let meta = number(&self.def(class)["meta"]);
            return match self.eval((class.0, meta)) {
                Ty::Class(meta, _) if itself => {
                    self.member(&Ty::Inst(meta, Vec::new()), name, None)
                }
                _ if itself || name.starts_with("__") => Ty::Unknown,
                _ => self.invoke(ty, "__getattr__"),
            };
        };
        let mut binding: Binding = self
            .generics(class)
            .into_iter()
            .zip(arguments.to_vec())
            .collect();
        let items: Vec<_> = items.iter().map(|t| apply(&binding, t)).collect();
        binding = self.generics(owner).into_iter().zip(items).collect();
        let def = self.def(owner);
        let own = |row: &Value| self.eval((owner.0, number(row)));
        let row = def["m"].get(name);
        let found = match self.declared(owner, name) {
            Some(ty) => ty,
            None => union(row.into_iter().chain(rows(&def["i"][name])).map(own)),
        };
        let found = apply(&binding, &found);
        let found = union(each(&found).iter().map(|found| match found {
            Ty::Func(id, None) => {
                let def = self.def(*id);
                if def["prop"] == true && !itself {
                    return apply(
                        &binding,
                        &self.returned(*id, Some(ty), &Arguments::default()),
                    );
                }
                match text(&def["m"]) {
                    "s" => found.clone(),
                    "c" => Ty::Func(*id, Some(Box::new(class_of(&instance(ty))))),
                    // Functions that instances hold are not methods.
                    _ if itself || def["c"].is_null() => found.clone(),
                    _ => Ty::Func(*id, Some(Box::new(ty.clone()))),
                }
            }
            // A descriptor returns what it is made for.
            Ty::Inst(id, _) if self.holder(*id, "__get__", None).is_some() => {
                self.result(&self.attribute(found, "__get__"), &Arguments::default())
            }
            Ty::Context(inner) => match &**inner {
                Ty::Func(id, None) if !itself => {
                    Ty::Context(Box::new(Ty::Func(*id, Some(Box::new(ty.clone())))))
                }
                _ => found.clone(),
            },
            found => adopt(found, ty),
        }));
        let constant = row.is_some_and(|r| self.row((owner.0, number(r)))[0] == "=");
        if itself && constant && self.is_enum(class) {
            return Ty::Inst(class, Vec::new());
        }
        found
    }

    fn parent(&self, file: usize, row: &Value) -> Ty {
        let given: Vec<_> = rows(&row[3])
            .map(|r| self.eval((file, number(r))))
            .collect();
        let (class, receiver) = match (&given[..], row[1].as_u64()) {
            ([Ty::Class(class, _), receiver, ..], _) => (*class, receiver.clone()),
            ([], Some(class)) => {
                let class = (file, class as usize);
                let receiver = match self.eval((file, number(&row[2]))) {
                    // `__new__` gets the class without being a class method.
                    Ty::Unknown => Ty::MeClass(class),
                    ty => ty,
                };
                (class, receiver)
            }
            _ => return Ty::Unknown,
        };
        Ty::Of("super", vec![Ty::Class(class, Vec::new()), receiver])
    }

    fn parameter(&self, id: Id, index: usize) -> Ty {
        let def = self.def(id);
        let own = &def["p"][index];
        let declared = |file: usize, own: &Value| {
            let ty = self.typed((file, number(&own[1])));
            match number(&own[3]) {
                1 => Ty::Of("list", vec![ty]),
                2 => Ty::Of("dict", vec![Ty::Unknown, ty]),
                _ => ty,
            }
        };
        if number(&own[1]) != 0 {
            return declared(id.0, own);
        }
        if let Some(class) = def["c"].as_u64() {
            let class = (id.0, class as usize);
            if index == 0 {
                match text(&def["m"]) {
                    "" => return Ty::Me(class),
                    "c" => return Ty::MeClass(class),
                    _ if def["n"] == "__new__" => return Ty::MeClass(class),
                    _ => {}
                }
            }
            // An override without annotations keeps those of the base.
            if let Some((base, _)) = self.holder(class, text(&def["n"]), Some(class)) {
                let row = self.def(base)["m"].get(text(&def["n"])).map_or(0, number);
                if let Ty::Func(method, _) = self.eval((base.0, row)) {
                    let theirs = &self.def(method)["p"];
                    if theirs[index][0] == own[0] && number(&theirs[index][1]) != 0 {
                        return declared(method.0, &theirs[index]);
                    }
                }
            }
        }
        match (own[2].as_u64(), number(&own[3])) {
            (Some(default), 0) => match self.eval((id.0, default as usize)) {
                Ty::None => Ty::Unknown,
                ty => ty,
            },
            _ => Ty::Unknown,
        }
    }

    // Calls

    fn arguments(&self, file: usize, row: &Value) -> Arguments {
        let value = |row: &Value| self.eval((file, number(row)));
        Arguments {
            positional: rows(&row[2]).map(value).collect(),
            keywords: row[3]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(name, row)| (name.to_owned(), value(row)))
                .collect(),
            open: row[4] == true,
        }
    }

    fn call(&self, file: usize, row: &Value) -> Ty {
        let callee = self.eval((file, number(&row[1])));
        let first = || (file, number(&row[2][0]));
        if let Ty::Ext(name) = &callee {
            match name.rsplit('.').next().unwrap_or_default() {
                "cast" => return self.typed(first()),
                "TypeVar" => {
                    let bound = match row[3].get("bound") {
                        Some(bound) => self.typed((file, number(bound))),
                        None => Ty::Unknown,
                    };
                    // The row of the call identifies the variable.
                    let id = (file, number(&row[1]) << 32 | number(&row[2][0]));
                    let id = self.variable(file, row).map_or(id, |r| (file, r));
                    return Ty::ClassOf(Box::new(Ty::Var(id, Box::new(bound))));
                }
                "NewType" => {
                    return Ty::ClassOf(Box::new(self.typed((file, number(&row[2][1])))));
                }
                _ => {}
            }
        }
        if callee == Ty::Unknown {
            return Ty::Unknown;
        }
        self.result(&callee, &self.arguments(file, row))
    }

    /// The module variable that holds a type variable.
    fn variable(&self, file: usize, row: &Value) -> Option<usize> {
        let defs = rows(&self.files[file].facts["defs"]);
        let rows = &self.files[file].facts["rows"];
        defs.filter(|d| d["k"] == "v").find_map(|def| {
            let value = number(&def["v"][0]);
            std::ptr::eq(&rows[value], row).then_some(value)
        })
    }

    fn result(&self, callee: &Ty, arguments: &Arguments) -> Ty {
        match callee {
            Ty::Union(list) => union(list.iter().map(|ty| self.result(ty, arguments))),
            Ty::Class(class, items) => {
                let variables = self.generics(*class);
                if !items.is_empty() || variables.is_empty() {
                    return Ty::Inst(*class, items.clone());
                }
                let mut binding = Binding::new();
                if let Some((owner, _)) = self.holder(*class, "__init__", None) {
                    let row = self.def(owner)["m"].get("__init__").map_or(0, number);
                    if let Ty::Func(id, _) = self.eval((owner.0, row)) {
                        binding = self.solve(id, true, arguments);
                    }
                }
                let items = variables.into_iter().map(|id| {
                    let found = binding.iter().find(|b| b.0 == id);
                    found.map_or(Ty::Unknown, |b| b.1.clone())
                });
                Ty::Inst(*class, items.collect())
            }
            Ty::MeClass(_) | Ty::ClassOf(_) => instance(callee),
            Ty::Inst(..) | Ty::Me(_) => match self.member(callee, "__call__", None) {
                method @ Ty::Func(..) => self.result(&method, arguments),
                _ => Ty::Unknown,
            },
            Ty::Callable(result) => (**result).clone(),
            Ty::Func(id, receiver) => self.returned(*id, receiver.as_deref(), arguments),
            Ty::Context(inner) => {
                let made = self.result(inner, arguments);
                Ty::Of("ctx", vec![self.element(&made)])
            }
            Ty::Ext(name) => self.external_call(name, arguments),
            Ty::Bound(base, name) => external::method(base, name),
            _ => Ty::Unknown,
        }
    }

    fn external_call(&self, name: &str, arguments: &Arguments) -> Ty {
        let first = arguments.positional.first().unwrap_or(&Ty::Unknown);
        let list = |ty| Ty::Of("list", vec![ty]);
        match name.rsplit('.').next().unwrap_or_default() {
            "list" | "set" | "frozenset" | "tuple" | "sorted" | "iter" | "reversed" | "deque"
            | "aiter" | "chain" => {
                list(union(arguments.positional.iter().map(|t| self.element(t))))
            }
            "next" | "anext" => {
                let next = self.result(&self.attribute(first, "__next__"), &Arguments::default());
                union([self.element(first), next])
            }
            "enumerate" => list(Ty::Tuple(vec![
                Ty::Of("other", vec![]),
                self.element(first),
            ])),
            "zip" => list(Ty::Tuple(
                arguments
                    .positional
                    .iter()
                    .map(|t| self.element(t))
                    .collect(),
            )),
            "map" => list(self.result(first, &Arguments::default())),
            "filter" => list(
                arguments
                    .positional
                    .get(1)
                    .map_or(Ty::Unknown, |t| self.element(t)),
            ),
            "min" | "max" if arguments.positional.len() == 1 => self.element(first),
            "min" | "max" => union(arguments.positional.iter().cloned()),
            "type" if arguments.positional.len() == 1 => class_of(first),
            "copy" | "deepcopy" | "replace" | "proxy" => first.clone(),
            "dict" => match first {
                Ty::Of("dict", _) => first.clone(),
                _ => Ty::Of("dict", Vec::new()),
            },
            "defaultdict" => Ty::Of(
                "dict",
                vec![Ty::Unknown, self.result(first, &Arguments::default())],
            ),
            "partial" => Ty::Callable(Box::new(self.result(first, arguments))),
            "ref" => Ty::Callable(Box::new(first.clone())),
            "__new__" => instance(first),
            "nullcontext" | "closing" | "aclosing" => Ty::Of("ctx", vec![first.clone()]),
            "run" | "run_until_complete" => self.awaited(first),
            "create_task" | "ensure_future" | "wait_for" | "shield" => {
                Ty::Of("await", vec![self.awaited(first)])
            }
            _ => Ty::Unknown,
        }
    }

    /// What a function returns for a receiver and arguments.
    fn returned(&self, id: Id, receiver: Option<&Ty>, arguments: &Arguments) -> Ty {
        let def = self.def(id);
        let overloads: Vec<_> = rows(&def["ov"]).map(|d| (id.0, number(d))).collect();
        let id = if overloads.is_empty() {
            id
        } else {
            let fits = |o: &Id| self.fits(*o, receiver.is_some(), arguments);
            match overloads.into_iter().find(fits) {
                Some(id) => id,
                None => return Ty::Unknown,
            }
        };
        let def = self.def(id);
        let row = |value: &Value| self.eval((id.0, number(value)));
        let generator = rows(&def["y"]).next().is_some();
        let mut found = if number(&def["r"]) != 0 {
            self.typed((id.0, number(&def["r"])))
        } else if generator {
            Ty::Of("list", vec![union(rows(&def["y"]).map(row))])
        } else {
            union(rows(&def["o"]).map(row))
        };
        if has_variable(&found) {
            let mut binding = self.solve(id, receiver.is_some(), arguments);
            if let (Some(own), Some(first)) = (receiver, def["p"][0][1].as_u64()) {
                self.unify(&self.typed((id.0, first as usize)), own, &mut binding);
            }
            found = apply(&binding, &found);
        }
        if let Some((receiver, class)) = receiver.zip(def["c"].as_u64()) {
            if let Some((own, items, _)) = Self::receiver(receiver) {
                let binding: Binding = self.generics(own).into_iter().zip(items.to_vec()).collect();
                let order = self.order(own);
                let class = (id.0, class as usize);
                let theirs = order.iter().find_map(|base| match base {
                    Base::Own(id, items) if *id == class => Some(items),
                    _ => None,
                });
                let items = theirs.into_iter().flatten().map(|t| apply(&binding, t));
                found = apply(
                    &self.generics(class).into_iter().zip(items).collect(),
                    &found,
                );
            }
            found = adopt(&found, receiver);
        }
        if def["async"] == true && !generator {
            return Ty::Of("await", vec![found]);
        }
        found
    }

    /// Whether a call can mean this overload.
    fn fits(&self, id: Id, bound: bool, arguments: &Arguments) -> bool {
        let parameters: Vec<_> = rows(&self.def(id)["p"]).skip(usize::from(bound)).collect();
        let variadic = |star| parameters.iter().any(|p| number(&p[3]) == star);
        let accepts = |parameter: &Value, ty: &Ty| {
            let wanted = self.typed((id.0, number(&parameter[1])));
            each(&wanted).iter().any(|w| self.accepts(w, ty))
        };
        let mut given = arguments.positional.iter();
        for parameter in &parameters {
            let name = text(&parameter[0]);
            let keyword = arguments.keywords.iter().find(|(key, _)| key == name);
            let positional = (parameter[4] != true && number(&parameter[3]) == 0)
                .then(|| given.next())
                .flatten();
            match keyword.map(|(_, ty)| ty).or(positional) {
                Some(ty) if number(&parameter[3]) == 0 => {
                    if !accepts(parameter, ty) {
                        return false;
                    }
                }
                Some(_) => {}
                None => {
                    let required = parameter[2].is_null() && number(&parameter[3]) == 0;
                    if required && !arguments.open {
                        return false;
                    }
                }
            }
        }
        let named = |name: &str| {
            parameters
                .iter()
                .any(|p| p[0] == name && number(&p[3]) == 0)
        };
        (variadic(1) || given.next().is_none())
            && (variadic(2) || arguments.keywords.iter().all(|(name, _)| named(name)))
    }

    /// Whether an argument can have a declared type, when both are known.
    fn accepts(&self, wanted: &Ty, given: &Ty) -> bool {
        let callable = |ty: &Ty| {
            matches!(
                ty,
                Ty::Func(..) | Ty::Callable(_) | Ty::Class(..) | Ty::MeClass(_)
            )
        };
        let data = |ty: &Ty| matches!(ty, Ty::Of(..) | Ty::Tuple(_));
        match (wanted, given) {
            (Ty::Of("literal", values), given) => {
                matches!(given, Ty::Of("constant", own) if values.iter().any(|v| match v {
                    Ty::Of(_, v) => v == own,
                    _ => false,
                }))
            }
            (Ty::Unknown, _) | (_, Ty::Unknown) => true,
            (Ty::Var(_, bound), given) => **bound == Ty::Unknown || self.accepts(bound, given),
            (Ty::None, given) => *given == Ty::None,
            (_, Ty::None) => false,
            (wanted, Ty::Union(list)) => list.iter().any(|t| self.accepts(wanted, t)),
            (Ty::Inst(a, _), Ty::Inst(b, _) | Ty::Me(b)) => self.derives(*b, *a),
            (Ty::Inst(..), given) => !data(given) && !callable(given),
            (Ty::Callable(_), given) => !data(given),
            (Ty::ClassOf(_) | Ty::Class(..), given) => {
                !data(given) && !matches!(given, Ty::Func(..) | Ty::Inst(..))
            }
            (Ty::Of(a, _), Ty::Of("constant", _)) => *a == "other",
            (Ty::Of(a, _), Ty::Of(b, _)) => a == b || [a, b].iter().any(|n| **n == "other"),
            (wanted, given) => {
                !(data(wanted) && (callable(given) || matches!(given, Ty::Inst(..))))
            }
        }
    }

    fn solve(&self, id: Id, bound: bool, arguments: &Arguments) -> Binding {
        let mut binding = Binding::new();
        let mut given = arguments.positional.iter();
        for parameter in rows(&self.def(id)["p"]).skip(usize::from(bound)) {
            let keyword = arguments
                .keywords
                .iter()
                .find(|(key, _)| parameter[0] == key.as_str());
            let positional = || {
                let plain = number(&parameter[3]) == 0 && parameter[4] != true;
                plain.then(|| given.next()).flatten()
            };
            if let Some(ty) = keyword.map(|(_, ty)| ty).or_else(positional) {
                let wanted = self.typed((id.0, number(&parameter[1])));
                self.unify(&wanted, ty, &mut binding);
            }
        }
        binding
    }

    fn unify(&self, wanted: &Ty, given: &Ty, binding: &mut Binding) {
        match (wanted, given) {
            (_, Ty::Unknown) => {}
            (Ty::Var(id, _), given) => {
                if !binding.iter().any(|b| b.0 == *id) {
                    binding.push((*id, given.clone()));
                }
            }
            (Ty::Union(list), given) => {
                for wanted in list {
                    self.unify(wanted, given, binding);
                }
            }
            (Ty::ClassOf(inner), Ty::Class(..) | Ty::MeClass(_) | Ty::ClassOf(_)) => {
                self.unify(inner, &instance(given), binding);
            }
            (Ty::Callable(result), Ty::Func(..) | Ty::Callable(_) | Ty::Class(..)) => {
                self.unify(result, &self.result(given, &Arguments::default()), binding);
            }
            (Ty::Inst(a, theirs), Ty::Inst(b, ours)) => {
                let own: Binding = self.generics(*b).into_iter().zip(ours.clone()).collect();
                for base in self.order(*b).iter() {
                    if let Base::Own(id, items) = base {
                        if id == a {
                            for (wanted, given) in theirs.iter().zip(items) {
                                self.unify(wanted, &apply(&own, given), binding);
                            }
                        }
                    }
                }
            }
            (Ty::Of(a, theirs), Ty::Of(b, ours)) if a == b => {
                for (wanted, given) in theirs.iter().zip(ours) {
                    self.unify(wanted, given, binding);
                }
            }
            (Ty::Of("list", theirs), given) if theirs.len() == 1 => {
                self.unify(&theirs[0], &self.element(given), binding);
            }
            (Ty::Tuple(theirs), Ty::Tuple(ours)) => {
                for (wanted, given) in theirs.iter().zip(ours) {
                    self.unify(wanted, given, binding);
                }
            }
            _ => {}
        }
    }

    // Protocols of the language

    /// Call a method without arguments, as syntax does.
    fn invoke(&self, ty: &Ty, name: &str) -> Ty {
        match self.member(ty, name, None) {
            method @ Ty::Func(..) => self.result(&method, &Arguments::default()),
            _ => Ty::Unknown,
        }
    }

    /// Base from typing or the builtins, as in `class Names(List[str])`.
    fn builtin_base(&self, ty: &Ty) -> Option<Ty> {
        let (class, arguments, _) = Self::receiver(ty)?;
        let binding: Binding = self
            .generics(class)
            .into_iter()
            .zip(arguments.to_vec())
            .collect();
        self.order(class).iter().find_map(|base| match base {
            Base::Other(ty @ Ty::Of("list" | "dict" | "ctx" | "await", _)) => {
                Some(apply(&binding, ty))
            }
            _ => None,
        })
    }

    fn element(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Union(list) => union(list.iter().map(|ty| self.element(ty))),
            Ty::Tuple(items) => union(items.iter().cloned()),
            Ty::Of("list" | "dict", items) => items.first().cloned().unwrap_or(Ty::Unknown),
            Ty::Class(id, _) if self.is_enum(*id) => instance(ty),
            Ty::Var(..) => self.element(&Self::bounded(ty)),
            Ty::Inst(..) | Ty::Me(_) => {
                for (start, next) in [("__iter__", "__next__"), ("__aiter__", "__anext__")] {
                    let found = match self.invoke(ty, start) {
                        same if same == *ty => self.invoke(ty, next),
                        made @ (Ty::Inst(..) | Ty::Me(_)) => self.invoke(&made, next),
                        Ty::Unknown => continue,
                        other => return self.element(&other),
                    };
                    return self.awaited(&found);
                }
                match self.builtin_base(ty) {
                    Some(base) => self.element(&base),
                    None => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }

    fn entered(&self, ty: &Ty, name: &str) -> Ty {
        match ty {
            Ty::Union(list) => union(list.iter().map(|ty| self.entered(ty, name))),
            Ty::Of("ctx", items) => items.first().cloned().unwrap_or(Ty::Unknown),
            Ty::Var(..) => self.entered(&Self::bounded(ty), name),
            Ty::Inst(..) | Ty::Me(_) => match self.builtin_base(ty) {
                Some(base @ Ty::Of("ctx", _)) if self.invoke(ty, name) == Ty::Unknown => {
                    self.entered(&base, name)
                }
                _ => match self.invoke(ty, name) {
                    Ty::Of("await", items) => items.first().cloned().unwrap_or(Ty::Unknown),
                    found => found,
                },
            },
            _ => Ty::Unknown,
        }
    }

    fn awaited(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Union(list) => union(list.iter().map(|ty| self.awaited(ty))),
            Ty::Of("await", items) => items.last().cloned().unwrap_or(Ty::Unknown),
            ty => ty.clone(),
        }
    }

    fn subscript(&self, id: Id, row: &Value) -> Ty {
        let base = self.eval((id.0, number(&row[1])));
        union(each(&base).iter().map(|ty| match ty {
            Ty::Tuple(items) => match row[3].as_u64() {
                Some(nth) => items.get(nth as usize).cloned().unwrap_or(Ty::Unknown),
                None => union(items.iter().cloned()),
            },
            Ty::Of("list", items) => items.first().cloned().unwrap_or(Ty::Unknown),
            Ty::Of("dict", items) => items.get(1).cloned().unwrap_or(Ty::Unknown),
            Ty::Class(class, _) if self.is_enum(*class) => instance(ty),
            // `Generic[T]` as a value.
            Ty::Class(..) => class_of(&self.typed(id)),
            Ty::Ext(_) => ty.clone(),
            Ty::Inst(..) | Ty::Me(_) => match self.invoke(ty, "__getitem__") {
                Ty::Unknown => match self.builtin_base(ty) {
                    Some(Ty::Of("list", items)) => items.first().cloned().unwrap_or(Ty::Unknown),
                    Some(Ty::Of("dict", items)) => items.get(1).cloned().unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                },
                found => found,
            },
            _ => Ty::Unknown,
        }))
    }

    /// Apply `isinstance` or, for classes, `issubclass`.
    fn narrowed(&self, ty: &Ty, class: &Ty, truth: bool, itself: bool) -> Ty {
        let classes: Vec<Ty> = match class {
            Ty::Tuple(items) | Ty::Union(items) => items.iter().flat_map(each).cloned().collect(),
            ty => vec![ty.clone()],
        };
        let open = classes
            .iter()
            .any(|c| !matches!(c, Ty::Class(..) | Ty::Ext(_) | Ty::MeClass(_) | Ty::None));
        let ty = Self::bounded(ty);
        let plain = |ty: &Ty| if itself { instance(ty) } else { ty.clone() };
        let under = |ty: &Ty, class: &Ty| match (Self::receiver(ty), class) {
            (Some((own, ..)), Ty::Class(base, _) | Ty::MeClass(base)) => self.derives(own, *base),
            (Some((own, ..)), Ty::Ext(name)) => self.foreign(own, Some(name)),
            (None, Ty::Ext(name)) => external::same(ty, name),
            _ => false,
        };
        let mut kept = Vec::new();
        for ty in each(&ty) {
            let own = plain(ty);
            if !truth {
                if open || !classes.iter().any(|c| under(&own, c)) {
                    kept.push(ty.clone());
                }
                continue;
            }
            if classes.iter().any(|c| under(&own, c)) {
                kept.push(ty.clone());
                continue;
            }
            for class in &classes {
                let Some((id, ..)) = Self::receiver(class) else {
                    continue;
                };
                let narrower = match Self::receiver(&own) {
                    Some((base, ..)) => self.derives(id, base) || self.foreign(id, None),
                    None => true,
                };
                if narrower {
                    kept.push(if itself {
                        class.clone()
                    } else {
                        instance(class)
                    });
                }
            }
        }
        match union(kept) {
            // Nothing that was known fits, so the value is a new mix of classes.
            Ty::Unknown | Ty::None if truth && !open => {
                let own = classes.iter().filter(|c| Self::receiver(c).is_some());
                union(own.map(|c| if itself { c.clone() } else { instance(c) }))
            }
            found => found,
        }
    }

    // Targets

    /// What the names of several rows have in common.
    fn common(&self, found: Vec<(Option<Target>, bool)>) -> Option<Target> {
        let some = found.iter().any(|(_, none)| !none);
        let mut result = None;
        for (target, none) in found {
            // `name = None` stands in for something that is missing.
            if none && some {
                continue;
            }
            let target = target?;
            if result.is_some_and(|other| other != target) {
                return None;
            }
            result = Some(target);
        }
        result
    }

    /// The rows that a join leads to. Joins share parts and can be circular.
    fn leaves(&self, id: Id) -> Vec<Id> {
        let (mut stack, mut seen, mut result) = (vec![id], HashSet::new(), Vec::new());
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            let row = self.row(id);
            match text(&row[0]) {
                "U" => stack.extend(rows(row).skip(1).map(|r| (id.0, number(r)))),
                "is" | "not" => stack.push((id.0, number(&row[1]))),
                _ => result.push(id),
            }
        }
        // A module run as a script can import its own names.
        let own = |id: &Id| {
            let row = self.row(*id);
            row[0] == "M"
                && row[2].is_string()
                && self.module(id.0, text(&row[1])) == Some(Place::File(id.0))
        };
        if !result.iter().all(own) {
            result.retain(|id| !own(id));
        }
        result
    }

    fn target(&self, id: Id, depth: usize) -> Option<Target> {
        if depth > MAX_NESTING {
            return None;
        }
        let row = self.row(id);
        let at = |value: &Value| (id.0, number(value));
        let held = |(file, row, _): (usize, usize, usize)| self.target((file, row), depth + 1);
        match text(&row[0]) {
            "D" => {
                let own = at(&row[1]);
                let def = self.def(own);
                if def["k"] != "v" {
                    return Some(Target::Def(own));
                }
                // The first assignment declares a module variable.
                let defs = rows(&self.files[id.0].facts["defs"]);
                let first = defs
                    .enumerate()
                    .find(|(_, d)| d["k"] == "v" && d["n"] == def["n"])?;
                Some(Target::Def((id.0, first.0)))
            }
            "U" => {
                let leaves = self.leaves(id);
                let parts = leaves.into_iter().map(|id| {
                    let part = self.row(id);
                    let none = part[0] == "D" && {
                        let def = self.def(at(&part[1]));
                        def["k"] == "v" && self.row(at(&def["v"][0]))[0] == "0"
                    };
                    (self.target(id, depth + 1), none)
                });
                self.common(parts.collect())
            }
            "is" | "not" | "K" => self.target(at(&row[1]), depth + 1),
            "G" => held(self.global(id.0, text(&row[1]), 0).0?),
            "M" => {
                let place = self.module(id.0, text(&row[1]))?;
                match row[2].as_str() {
                    Some(name) => self.named(&place, name, depth),
                    None => match place {
                        Place::File(file) => Some(Target::File(file)),
                        Place::Space(_) => None,
                    },
                }
            }
            "A" => {
                let name = text(&row[2]);
                let base = self.eval(at(&row[1]));
                let mut result = None;
                for ty in each(&base) {
                    let found = match ty {
                        Ty::Module(place) => self.named(place, name, depth),
                        Ty::Of("super", items) => match &items[..] {
                            [Ty::Class(after, _), receiver] => {
                                self.method(receiver, name, Some(*after), depth)
                            }
                            _ => None,
                        },
                        ty => match Self::bounded(ty) {
                            Ty::Union(_) => return None,
                            ty if Self::receiver(&ty).is_some() => {
                                self.method(&ty, name, None, depth)
                            }
                            _ => continue,
                        },
                    };
                    let found = found?;
                    if result.is_some_and(|other| other != found) {
                        return None;
                    }
                    result = Some(found);
                }
                result
            }
            _ => None,
        }
    }

    fn named(&self, place: &Place, name: &str, depth: usize) -> Option<Target> {
        match self.exported(place, name)? {
            Ok((file, row, _)) => self.target((file, row), depth + 1),
            Err(Place::File(file)) => Some(Target::File(file)),
            Err(Place::Space(_)) => None,
        }
    }

    fn method(&self, ty: &Ty, name: &str, after: Option<Id>, depth: usize) -> Option<Target> {
        let (class, _, itself) = Self::receiver(ty)?;
        let Some((owner, _)) = self.holder(class, name, after) else {
            let meta = number(&self.def(class)["meta"]);
            return match self.eval((class.0, meta)) {
                Ty::Class(meta, _) if itself && !self.foreign(class, None) => {
                    self.method(&Ty::Inst(meta, Vec::new()), name, None, depth + 1)
                }
                _ => None,
            };
        };
        let row = self.def(owner)["m"].get(name)?;
        self.target((owner.0, number(row)), depth + 1)
    }

    fn node(&self, target: Target) -> Option<&'a Value> {
        match target {
            Target::File(file) => self.files[file].node,
            Target::Def(id) => {
                let def = self.def(id);
                let here = self.files[id.0]
                    .nodes
                    .get(&(def["l"].as_u64()?, text(&def["n"])))?;
                unique(here.iter().copied())
            }
        }
    }

    pub(super) fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let file = *self.paths.get(path)?;
        let node = self.node(self.target((file, number(&site["py"])), 0)?)?;
        let name = site["referenceName"].as_str()?;
        let kind = node["kind"].as_str()?;
        let hit = |strategy, confidence| {
            Some(Hit {
                node,
                strategy,
                confidence,
            })
        };
        match site["referenceKind"].as_str()? {
            "function_ref" => {
                return matches!(kind, "function" | "method" | "class")
                    .then(|| hit("function-ref", 0.95))
                    .flatten()
            }
            "extends" if kind != "class" => return None,
            "calls" if kind == "file" => return None,
            _ => {}
        }
        if kind == "file" || name.contains('.') && kind != "method" {
            return Some(Hit::imported(node));
        }
        match ranked(names, files, path, "python", site, name) {
            Some((best, confidence)) if best["id"] == node["id"] => hit("exact-match", confidence),
            _ if kind == "method" => hit("instance-method", 0.9),
            _ if node["filePath"] != path => Some(Hit::imported(node)),
            _ => hit("exact-match", 0.9),
        }
    }
}

#[cfg(test)]
mod tests;
