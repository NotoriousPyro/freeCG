// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Lean 4 names, by the rules of `Lean.ResolveName`.
//!
//! A name is looked up in the namespaces around it from the inside out, then as a full name
//! together with what `open` and `export` add. Only declarations of the same file above it
//! and of files that it imports, directly or through others, are seen. If a name can mean
//! two declarations, the compiler decides by their types. This leaves it out.

pub mod part;
pub(crate) mod slim;
pub(crate) mod translate;

use super::{list, nodes, Files, Hit};
use crate::files::{FastMap, FastSet};
use crate::parallel;
use crate::value::Value;
use hashbrown::HashTable;
use std::sync::{Arc, Mutex, PoisonError};

/// Some of `BLOCK` files in a row.
type Block = Arc<[u64; BLOCK / 64]>;
const BLOCK: usize = 4096;

/// A set of files. What a file sees is nearly what its largest import sees, so sets
/// share the blocks that are equal. Otherwise they grow with the square of the files.
#[derive(Clone, Default)]
struct Set(Vec<Option<Block>>);

impl Set {
    fn has(&self, file: usize) -> bool {
        let block = self.0.get(file / BLOCK).and_then(Option::as_ref);
        block.is_some_and(|b| b[file % BLOCK / 64] >> (file % 64) & 1 == 1)
    }

    fn add(&mut self, file: usize) {
        if self.has(file) {
            return;
        }
        if self.0.len() <= file / BLOCK {
            self.0.resize(file / BLOCK + 1, None);
        }
        let block = self.0[file / BLOCK].get_or_insert_with(|| Arc::new([0; BLOCK / 64]));
        Arc::make_mut(block)[file % BLOCK / 64] |= 1 << (file % 64);
    }

    fn join(&mut self, other: &Self) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), None);
        }
        for (own, other) in self.0.iter_mut().zip(&other.0) {
            let Some(other) = other else { continue };
            let Some(block) = own else {
                *own = Some(other.clone());
                continue;
            };
            let within = |a: &Block, b: &Block| a.iter().zip(b.iter()).all(|(a, b)| a & !b == 0);
            if Arc::ptr_eq(block, other) || within(other, block) {
                continue;
            }
            if within(block, other) {
                *block = other.clone();
                continue;
            }
            for (own, other) in Arc::make_mut(block).iter_mut().zip(other.iter()) {
                *own |= other;
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Import {
    file: usize,
    public: bool,
}

/// How a file starts.
struct Header<'a> {
    path: &'a str,
    imports: Vec<(&'a str, bool)>,
    prelude: bool,
}

#[derive(Clone, Copy)]
struct Declaration<'a> {
    file: u32,
    /// The number of the name in `Index::made`, from 1, if an attribute of the node makes it.
    made: u32,
    node: &'a Value,
    private: bool,
    protected: bool,
}

/// The declarations of one name. Most names have one.
struct Declarations<'a> {
    /// The full name, if it is not that of the first node.
    name: Option<Box<str>>,
    first: Declaration<'a>,
    /// In a box, since a large project has millions of names and an empty `Vec` is large.
    #[allow(clippy::box_collection)]
    others: Option<Box<Vec<Declaration<'a>>>>,
}

impl<'a> Declarations<'a> {
    fn is(&self, name: &str) -> bool {
        match &self.name {
            Some(own) => **own == *name,
            None => is_full(self.first.node, name),
        }
    }

    fn iter(&self) -> impl Iterator<Item = &Declaration<'a>> {
        std::iter::once(&self.first).chain(self.others.iter().flat_map(|others| others.iter()))
    }
}

/// Declarations by full name. A large project has millions, so the table has only their
/// numbers and not their names.
#[derive(Default)]
struct Names<'a> {
    list: Vec<Declarations<'a>>,
    numbers: HashTable<(u32, u32)>,
}

impl<'a> Names<'a> {
    fn hash(name: &str) -> u32 {
        (part::hash(name) >> 32) as u32
    }

    fn spread(hash: u32) -> u64 {
        // The table uses the low and the highest bits.
        u64::from(hash) << 32 | u64::from(hash)
    }

    fn reserve(&mut self, count: usize) {
        self.list.reserve_exact(count);
        let spread = |(own, _): &(u32, u32)| Self::spread(*own);
        self.numbers.reserve(count, spread);
    }

    fn number(&self, name: &str) -> Option<usize> {
        let hash = Self::hash(name);
        let same = |(own, at): &(u32, u32)| *own == hash && self.list[*at as usize].is(name);
        let (_, at) = self.numbers.find(Self::spread(hash), same)?;
        Some(*at as usize)
    }

    fn get(&self, name: &str) -> Option<&Declarations<'a>> {
        Some(&self.list[self.number(name)?])
    }

    fn get_mut(&mut self, name: &str) -> Option<&mut Declarations<'a>> {
        let at = self.number(name)?;
        Some(&mut self.list[at])
    }

    fn add(&mut self, name: &str, new: Declaration<'a>) {
        if let Some(known) = self.get_mut(name) {
            return known.others.get_or_insert_default().push(new);
        }
        let hash = Self::hash(name);
        let at = self.list.len() as u32;
        let spread = |(own, _): &(u32, u32)| Self::spread(*own);
        self.numbers
            .insert_unique(Self::spread(hash), (hash, at), spread);
        self.list.push(Declarations {
            name: (!is_full(new.node, name)).then(|| name.into()),
            first: new,
            others: None,
        });
    }
}

/// What `x` in `x.member` is.
#[derive(Default)]
struct Type<'a> {
    node: Option<Declaration<'a>>,
    /// Full names of a type that is not declared here, such as one of the compiler.
    names: Vec<String>,
    /// The last argument, and whether it is the only one.
    inner: Option<(Place, &'a Value, bool)>,
}

/// What a use cannot see in its own file.
#[derive(Clone, Copy, Default)]
struct See {
    /// Its line, if something of the name is declared further down.
    before: Option<u64>,
    /// The address of the declaration around it, in its type, or 0.
    not: usize,
}

/// A file and the number of a context there.
#[derive(Clone, Copy)]
struct Place(usize, usize);

/// A declaration, and the type of `x.toParent`.
struct Member<'a> {
    of: Declaration<'a>,
    parent: Option<Declaration<'a>>,
}

/// Steps from a name to its type and on, against circles.
const DEPTH: usize = 12;

/// Strength and type of the operators of the compiler. An empty name is no type that a
/// member is looked up in.
fn operator(text: &str) -> Option<(u64, &'static str)> {
    Some(match text {
        "→" => (25, "Function"),
        "↔" => (20, "Iff"),
        "∃" => (0, "Exists"),
        "∨" => (30, "Or"),
        "∧" => (35, "And"),
        "×" => (35, "Prod"),
        "¬" => (40, "Not"),
        "=" => (50, "Eq"),
        "≠" => (50, "Ne"),
        "≤" => (50, "LE.le"),
        "<" => (50, "LT.lt"),
        "≥" => (50, "GE.ge"),
        ">" => (50, "GT.gt"),
        "∈" => (50, "Membership.mem"),
        "⊆" => (50, "HasSubset.Subset"),
        "⊂" => (50, "HasSSubset.SSubset"),
        "∣" => (50, "Dvd.dvd"),
        "∉" | "==" | "!=" | "≈" => (50, ""),
        "+" | "-" | "∪" | "++" | "::" | "⊔" | "⊓" | "%" | "*" | "/" | "∩" | "\\" | "•" | "^"
        | "∘" | "⁻¹" => (65, ""),
        _ => return None,
    })
}

/// Strength, a type of the compiler, and notation of the program with its file.
type Operator<'a> = (u64, &'static str, Option<(usize, &'a Value)>);

/// `open A`, with the namespaces that `A` can mean.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Open<'a> {
    All(String),
    Except(String, Vec<&'a str>),
    /// Only the notation of a namespace.
    Scoped(String),
    /// A name here and the full names it can mean.
    Named(&'a str, Vec<String>),
}

struct Context<'a> {
    space: &'a str,
    opens: Opens<'a>,
}

/// All that is open somewhere. Most places of a project share it with others, so each is
/// kept once, and so is each clause: a list often has all clauses of another.
type Opens<'a> = Arc<[Arc<Open<'a>>]>;

#[derive(Default)]
struct Shared<'a> {
    opens: FastSet<Opens<'a>>,
    clauses: FastSet<Arc<Open<'a>>>,
}

impl<'a> Shared<'a> {
    fn clause(&mut self, clause: Open<'a>) -> Arc<Open<'a>> {
        if let Some(known) = self.clauses.get(&clause) {
            return known.clone();
        }
        let new = Arc::new(clause);
        self.clauses.insert(new.clone());
        new
    }

    fn opens(&mut self, clauses: Vec<Arc<Open<'a>>>) -> Opens<'a> {
        if let Some(known) = self.opens.get(&clauses[..]) {
            return known.clone();
        }
        let new = Opens::from(clauses);
        self.opens.insert(new.clone());
        new
    }
}

pub(super) struct Index<'a> {
    /// Files that each file sees.
    seen: Vec<Set>,
    declarations: Names<'a>,
    /// Files that add to each namespace.
    spaces: FastMap<String, Vec<u32>>,
    /// `export A (x)` by the new name: file and full old name.
    exports: FastMap<String, Vec<(usize, String)>>,
    imports: Vec<Vec<Option<Import>>>,
    contexts: Vec<Vec<Context<'a>>>,
    /// For each node of each file, the number of its type there, from 1.
    types: Vec<Box<[u32]>>,
    notations: FastMap<&'a str, Vec<(usize, &'a Value)>>,
    /// Names of declarations that attributes make, and whether by `to_dual`.
    made: Vec<(String, bool)>,
    /// What `to_additive` and `to_dual` make of a name.
    translations: [FastMap<String, String>; 2],
    /// Ends of names that attributes make, by the address of the node or by name.
    longer: FastMap<usize, &'a Value>,
    longer_names: FastMap<String, &'a Value>,
    /// Own fields of a structure by its full name.
    fields: FastMap<String, Vec<&'a str>>,
    places: FastMap<&'a str, usize>,
    files: Vec<&'a Value>,
    /// Names that were looked up without regard to imports, as hashes.
    asked: FastSet<u64>,
}

fn join(space: &str, name: &str) -> String {
    match space {
        "" => name.to_owned(),
        _ => format!("{space}.{name}"),
    }
}

/// The namespace around a namespace.
fn outer(space: &str) -> Option<&str> {
    match space {
        "" => None,
        _ => Some(space.rsplit_once('.').map_or("", |p| p.0)),
    }
}

/// Whether `full` gives this name.
fn is_full(node: &Value, name: &str) -> bool {
    let Some(own) = node["qualifiedName"].as_str() else {
        return false;
    };
    let mut rest = name;
    for (at, part) in own.split("::").enumerate() {
        let start = if at == 0 {
            Some(rest)
        } else {
            rest.strip_prefix('.')
        };
        match start.and_then(|rest| rest.strip_prefix(part)) {
            Some(next) => rest = next,
            None => return false,
        }
    }
    rest.is_empty()
}

fn full(node: &Value) -> Option<String> {
    Some(node["qualifiedName"].as_str()?.replace("::", "."))
}

/// Names of what the compiler makes for a type.
fn generated(name: &str) -> bool {
    matches!(
        name,
        "rec"
            | "recOn"
            | "casesOn"
            | "noConfusion"
            | "noConfusionType"
            | "below"
            | "brecOn"
            | "ctorIdx"
            | "toCtorIdx"
            | "ext"
            | "ext_iff"
    )
}

/// More of them, which only the compiler names in full.
fn derived(name: &str) -> bool {
    let numbered = ["eq_", "match_", "proof_"].iter().any(|start| {
        let rest = name.strip_prefix(start).unwrap_or_default();
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    });
    numbered
        || matches!(
            name,
            "mk" | "inj"
                | "injEq"
                | "eq_def"
                | "eq_unfold"
                | "induct"
                | "induct_unfolding"
                | "fun_cases"
                | "fun_cases_unfolding"
                | "mutual_induct"
                | "partial_fixpoint_induct"
                | "sizeOf_spec"
        )
}

/// Whether this is a directory, with its slash, or nothing.
fn whole_root(root: &str) -> bool {
    root.is_empty() || root.ends_with('/')
}

/// Files by the last part of their path. An import names the end of a path.
#[derive(Default)]
struct Modules<'a> {
    files: FastMap<&'a str, Vec<(usize, &'a str)>>,
    /// Directories that modules are named from, with the number of imports that fit no other
    /// file and of all that fit. The
    /// module `Lean.Meta` of the compiler is not `A/Lean/Meta.lean`, if others import
    /// `A.Lean.Meta`.
    roots: FastMap<String, (usize, usize)>,
}

fn module_path(name: &str) -> String {
    format!("{}.lean", name.replace('.', "/"))
}

impl<'a> Modules<'a> {
    /// Files that a module name can mean, with the directory in front of the name.
    fn fitting(&self, path: &str) -> impl Iterator<Item = (usize, &'a str, &'a str)> {
        let pool = self.files.get(path.rsplit('/').next().unwrap_or(path));
        let found = pool.into_iter().flatten().filter_map(|(at, p)| {
            let root = p.strip_suffix(path)?;
            (root.is_empty() || root.ends_with('/')).then_some((*at, *p, root))
        });
        found.collect::<Vec<_>>().into_iter()
    }

    fn vote(&mut self, name: &str) {
        let path = module_path(name);
        let found: Vec<_> = self.fitting(&path).collect();
        for (_, _, root) in &found {
            let votes = self.roots.entry((*root).to_owned()).or_default();
            votes.0 += usize::from(found.len() == 1);
            votes.1 += 1;
        }
    }

    /// The directory that the name of a module at a path starts from.
    fn root<'p>(&self, path: &'p str) -> &'p str {
        let ends = path.match_indices('/').map(|(at, _)| at + 1);
        let all = std::iter::once(0).chain(ends).map(|end| &path[..end]);
        let votes = |root: &str| self.roots.get(root).copied().unwrap_or_default();
        // The first of equals.
        all.rev().max_by_key(|root| votes(root)).unwrap_or_default()
    }

    fn find(&self, from: &str, name: &str) -> Option<usize> {
        let path = module_path(name);
        // The nearest root: packages of one repository can hold modules of one name.
        let shared = |p: &str| {
            let root = &p[..p.len() - path.len()];
            (
                from.starts_with(root),
                if from.starts_with(root) {
                    root.len()
                } else {
                    0
                },
            )
        };
        let found = self
            .fitting(&path)
            .filter(|(_, p, root)| self.root(p) == *root);
        let mut found: Vec<_> = found.collect();
        found.sort_by_key(|(_, p, _)| std::cmp::Reverse(shared(p)));
        match found[..] {
            [(only, ..)] => Some(only),
            [(first, a, _), (_, b, _), ..] if shared(a) > shared(b) => Some(first),
            _ => None,
        }
    }
}

/// Everything that files reach through imports, by an order in which each file comes after
/// what it imports.
fn closure(imports: &[Vec<Option<Import>>], follow: impl Fn(usize, &Import) -> bool) -> Vec<Set> {
    let mut found = vec![Set::default(); imports.len()];
    let mut state = vec![0_u8; imports.len()];
    for start in 0..imports.len() {
        let mut open = vec![start];
        while let Some(&file) = open.last() {
            if state[file] == 2 {
                open.pop();
                continue;
            }
            let next = imports[file].iter().flatten().filter(|i| follow(file, i));
            if state[file] == 0 {
                state[file] = 1;
                open.extend(next.map(|i| i.file).filter(|i| state[*i] == 0));
                continue;
            }
            let mut set = Set::default();
            let next: Vec<_> = next.map(|import| import.file).collect();
            next.iter().for_each(|import| set.join(&found[*import]));
            next.iter().for_each(|import| set.add(*import));
            found[file] = set;
            state[file] = 2;
            open.pop();
        }
    }
    found
}

/// The files that each file imports, by position. What is not found is `None`.
fn linked_imports(files: &[Header]) -> Vec<Vec<Option<Import>>> {
    let mut modules = Modules::default();
    for (at, file) in files.iter().enumerate() {
        let last = file.path.rsplit('/').next().unwrap_or(file.path);
        modules.files.entry(last).or_default().push((at, file.path));
    }
    for (import, _) in files.iter().flat_map(|file| &file.imports) {
        modules.vote(import);
    }
    parallel::map(files, |file| {
        let find = |name, public| {
            let file = modules.find(file.path, name)?;
            Some(Import { file, public })
        };
        let own = file
            .imports
            .iter()
            .map(|(name, public)| find(name, *public));
        let mut own: Vec<_> = own.collect();
        if !file.prelude {
            own.push(find("Init", true));
        }
        own
    })
}

impl<'a> Index<'a> {
    /// `imports` if they are known for all files, which are Lean files then.
    pub fn new(files: &'a Files, imports: Option<Vec<Vec<Option<Import>>>>) -> Self {
        let list_: Vec<(&'a str, &'a Value)> = files
            .iter()
            .filter(|(_, file)| file["lean"].is_object())
            .collect();
        let places: FastMap<&str, usize> =
            list_.iter().enumerate().map(|(i, f)| (f.0, i)).collect();
        let imports = imports.unwrap_or_else(|| {
            let head = |(path, file): &(&'a str, &'a Value)| Header {
                path,
                imports: list(&file["lean"]["imports"])
                    .map(|i| (i[0].as_str().unwrap_or_default(), i[1] == true))
                    .collect(),
                prelude: file["lean"]["prelude"] == true,
            };
            linked_imports(&list_.iter().map(head).collect::<Vec<_>>())
        });
        let module: Vec<bool> = list_
            .iter()
            .map(|(_, f)| f["lean"]["module"] == true)
            .collect();
        // What an importing module sees, and what any other file sees.
        let public = module
            .contains(&true)
            .then(|| closure(&imports, |file, import| import.public || !module[file]));
        let all = closure(&imports, |_, _| true);
        let seen = all
            .into_iter()
            .enumerate()
            .map(|(file, all)| {
                let Some(public) = public.as_ref().filter(|_| module[file]) else {
                    return all;
                };
                let mut set = Set::default();
                let own = || imports[file].iter().flatten().map(|import| import.file);
                own().for_each(|import| set.join(&public[import]));
                own().for_each(|import| set.add(import));
                set
            })
            .collect();
        drop(public);
        let mut index = Self {
            seen,
            declarations: Names::default(),
            spaces: FastMap::default(),
            exports: FastMap::default(),
            imports,
            contexts: Vec::new(),
            types: Vec::with_capacity(list_.len()),
            notations: FastMap::default(),
            fields: FastMap::default(),
            made: Vec::new(),
            translations: Default::default(),
            longer: FastMap::default(),
            longer_names: FastMap::default(),
            places,
            files: list_.iter().map(|(_, f)| *f).collect(),
            asked: FastSet::default(),
        };
        // Growing step by step would leave up to half of these empty.
        let count = |(_, file): &(&str, &'a Value)| {
            let made = ["others", "made"].map(|key| list(&file["lean"][key]).count());
            nodes(file).count() + made[0] + made[1]
        };
        let count = list_.iter().map(count).sum();
        index.declarations.reserve(count);
        for (at, (_, file)) in list_.iter().enumerate() {
            index.add(at, file);
        }
        index.make();
        let shared = Mutex::default();
        let contexts = parallel::map(&list_, |(path, file)| {
            index.contexts_of(index.places[path], file, &shared)
        });
        index.contexts = contexts;
        index
    }

    fn space(&mut self, name: &str, file: usize) {
        let mut name = name;
        while !name.is_empty() {
            let files = match self.spaces.get_mut(name) {
                Some(files) => files,
                None => self.spaces.entry(name.to_owned()).or_default(),
            };
            if files.last() == Some(&(file as u32)) {
                return;
            }
            files.push(file as u32);
            name = outer(name).unwrap_or_default();
        }
    }

    fn add(&mut self, at: usize, file: &'a Value) {
        for node in nodes(file) {
            let kind = node["kind"].as_str().unwrap_or_default();
            if matches!(kind, "file" | "import")
                || node["name"]
                    .as_str()
                    .is_none_or(|n| n.starts_with("instance "))
            {
                continue;
            }
            let Some(name) = full(node) else { continue };
            if kind == "namespace" {
                self.space(&name, at);
                continue;
            }
            self.space(outer(&name).unwrap_or_default(), at);
            if let (Some(of), Some(own), "field") = (outer(&name), node["name"].as_str(), kind) {
                self.fields.entry(of.to_owned()).or_default().push(own);
            }
            self.declare(&name, at, node);
        }
        for other in list(&file["lean"]["others"]) {
            if let (Some(name), Some(node)) = (other[0].as_str(), other[1].as_u64()) {
                self.space(outer(name).unwrap_or_default(), at);
                self.declare(name, at, &file["nodes"][node as usize]);
            }
        }
        let types = &file["lean"]["types"];
        let mut numbers = vec![0; nodes(file).count()];
        for i in 0..slim::count(types) {
            let own = slim::type_at(types, i).map(|own| own.node as usize);
            if let Some(number) = own.and_then(|node| numbers.get_mut(node)) {
                *number = i as u32 + 1;
            }
        }
        self.types.push(numbers.into());
        for longer in list(&file["lean"]["longer"]) {
            if let Some(node) = longer[1].as_u64() {
                self.longer
                    .insert(address(&file["nodes"][node as usize]), &longer[0]);
            } else if let Some(name) = longer[1].as_str() {
                self.longer_names.insert(name.to_owned(), &longer[0]);
                self.longer_names.insert(
                    join(longer[2].as_str().unwrap_or_default(), name),
                    &longer[0],
                );
            }
        }
        for notation in list(&file["lean"]["notations"]) {
            if let Some(text) = notation[0].as_str() {
                self.notations.entry(text).or_default().push((at, notation));
            }
        }
        for export in list(&file["lean"]["exports"]) {
            let [space, of, name] = [0, 1, 2].map(|i| export[i].as_str().unwrap_or_default());
            let found = self.exports.entry(join(space, name)).or_default();
            // The namespace is one around the command.
            let mut around = Some(space);
            while let Some(space) = around {
                found.push((at, join(&join(space, of), name)));
                around = outer(space);
            }
            self.space(space, at);
        }
    }

    /// Declarations that `to_additive` and `to_dual` make.
    fn make(&mut self) {
        let mut all = Vec::new();
        for (at, file) in self.files.iter().enumerate() {
            for made in list(&file["lean"]["made"]) {
                let node = made[3].as_u64().map(|i| &file["nodes"][i as usize]);
                let source = node.map_or_else(|| made[3].as_str().map(str::to_owned), full);
                if let (Some(source), Some(new)) = (source, made[1].as_str()) {
                    all.push((
                        source.matches('.').count(),
                        at,
                        source,
                        new,
                        node,
                        made[0] == "to_dual",
                        made[2] == true,
                    ));
                }
            }
        }
        // The new name of a namespace is that of the type with its name, so the short names
        // come first.
        all.sort_by_key(|m| (m.0, m.1));
        let mut known: [FastMap<String, String>; 2] = Default::default();
        for (_, at, source, new, node, dual, exists) in all {
            let known = &mut known[usize::from(dual)];
            let (space, last) = source.rsplit_once('.').unwrap_or(("", &source));
            let mut front = space;
            let space = loop {
                if let Some(new) = known.get(front) {
                    break format!("{new}{}", &space[front.len()..]);
                }
                match outer(front) {
                    Some(next) => front = next,
                    None => break space.to_owned(),
                }
            };
            let name = if let Some(name) = new.strip_prefix("_root_.") {
                name.to_owned()
            } else if new.is_empty() {
                let hints = list(&self.files[at]["lean"]["hints"]).filter(|h| h[0] == dual);
                let hints = hints.filter_map(|h| Some((h[1].as_str()?, h[2].as_str()?)));
                let hints: Vec<_> = hints
                    .flat_map(|(a, b)| [Some((a, b)), dual.then_some((b, a))])
                    .flatten()
                    .collect();
                join(&space, &translate::translated(last, dual, &hints))
            } else {
                // A name with fewer parts than the old one keeps the first ones.
                let keep = space.split('.').filter(|p| !p.is_empty());
                let keep: Vec<_> = keep
                    .take(
                        new.matches('.')
                            .count()
                            .abs_diff(source.matches('.').count()),
                    )
                    .collect();
                if new.matches('.').count() >= source.matches('.').count() {
                    new.to_owned()
                } else {
                    join(&keep.join("."), new)
                }
            };
            if name == source {
                continue;
            }
            if dual {
                known.entry(name.clone()).or_insert_with(|| source.clone());
            }
            self.asked.insert(part::hash(&source));
            known.entry(source).or_insert_with(|| name.clone());
            self.asked.insert(part::hash(&name));
            let Some(node) = node.filter(|_| !exists && self.declarations.get(&name).is_none())
            else {
                continue;
            };
            self.space(outer(&name).unwrap_or_default(), at);
            self.declare(&name, at, node);
            self.made.push((name.clone(), dual));
            // It is the first of its name.
            if let Some(new) = self.declarations.get_mut(&name) {
                new.first.made = self.made.len() as u32;
            }
        }
        self.translations = known;
    }

    /// What this looked up without regard to imports.
    pub fn asked(&self) -> part::Asked {
        let types = self.files.iter().flat_map(|file| nodes(file));
        let types = types.filter(|n| n["kind"] == "struct" || n["kind"] == "trait");
        let owners = types.filter_map(full).map(|name| part::hash(&name));
        part::Asked {
            owners: self.asked.iter().copied().chain(owners).collect(),
            names: self.asked.clone(),
        }
    }

    fn declare(&mut self, name: &str, file: usize, node: &'a Value) {
        let new = Declaration {
            made: 0,
            file: file as u32,
            node,
            private: node["visibility"] == "private",
            protected: node["visibility"] == "protected",
        };
        self.declarations.add(name, new);
    }

    /// The type of a declaration, with its file.
    fn type_of(&self, of: &Declaration) -> Option<(usize, slim::Type<'a>)> {
        let file = of.file as usize;
        let first = address(self.files[file]["nodes"].as_array()?.first()?);
        let node = address(of.node).checked_sub(first)? / size_of::<Value>();
        let number = self.types[file].get(node)?.checked_sub(1)?;
        let types = &self.files[file]["lean"]["types"];
        Some((file, slim::type_at(types, number as usize)?))
    }

    fn sees(&self, from: usize, file: usize) -> bool {
        from == file || self.seen[from].has(file)
    }

    fn is_space(&self, from: usize, name: &str) -> bool {
        let files = self.spaces.get(name);
        files.is_some_and(|files| files.iter().any(|f| self.sees(from, *f as usize)))
    }

    /// Namespaces that a name in `open` can mean.
    fn spaces_of(&self, from: usize, space: &str, name: &str, opens: &[Arc<Open>]) -> Vec<String> {
        if let Some(name) = name.strip_prefix("_root_.") {
            return vec![name.to_owned()];
        }
        let mut found = Vec::new();
        let mut around = Some(space);
        while let Some(space) = around {
            let full = join(space, name);
            if self.is_space(from, &full) {
                found.push(full);
                break;
            }
            around = outer(space);
        }
        for open in opens {
            if let Open::All(space) | Open::Except(space, _) = &**open {
                let full = join(space, name);
                if self.is_space(from, &full) && !found.contains(&full) {
                    found.push(full);
                }
            }
        }
        if found.is_empty() {
            // A namespace of another package.
            found.push(name.to_owned());
        }
        found
    }

    fn contexts_of(
        &self,
        from: usize,
        file: &'a Value,
        shared: &Mutex<Shared<'a>>,
    ) -> Vec<Context<'a>> {
        let lock = || shared.lock().unwrap_or_else(PoisonError::into_inner);
        let mut last: Option<(&Value, Opens<'a>)> = None;
        let mut all: Vec<Context<'a>> = Vec::new();
        for context in list(&file["lean"]["contexts"]) {
            let space = context[0].as_str().unwrap_or_default();
            // A number is that of another context, see `slim`.
            let known = match context[1].as_u64() {
                Some(at) => all.get(at as usize).map(|known| &known.opens),
                None => (last.as_ref())
                    .filter(|(of, _)| **of == context[1])
                    .map(|(_, opens)| opens),
            };
            if let Some(known) = known {
                let opens = known.clone();
                all.push(Context { space, opens });
                continue;
            }
            let before = context[1][0].as_u64().and_then(|at| all.get(at as usize));
            let mut opens = before.map_or_else(Vec::new, |before| before.opens.to_vec());
            for clause in list(&context[1]).skip(usize::from(before.is_some())) {
                let text = |i: usize| clause[i].as_str().unwrap_or_default();
                let spaces = self.spaces_of(from, text(0), text(1), &opens);
                let names = || list(&clause[3]).filter_map(Value::as_str);
                let mut new = Vec::new();
                match text(2) {
                    "" => new.extend(spaces.into_iter().map(Open::All)),
                    "scoped" => new.extend(spaces.into_iter().map(Open::Scoped)),
                    "hiding" => new.extend(
                        spaces
                            .into_iter()
                            .map(|s| Open::Except(s, names().collect())),
                    ),
                    "renaming" => {
                        let pairs: Vec<_> = names().collect();
                        for pair in pairs.as_chunks::<2>().0 {
                            let full = spaces.iter().map(|s| join(s, pair[0])).collect();
                            new.push(Open::Named(pair[1], full));
                        }
                    }
                    _ => {
                        for name in names() {
                            let full = spaces.iter().map(|s| join(s, name)).collect();
                            new.push(Open::Named(name, full));
                        }
                    }
                }
                let mut shared = lock();
                opens.extend(new.into_iter().map(|clause| shared.clause(clause)));
            }
            let opens = lock().opens(opens);
            last = Some((&context[1], opens.clone()));
            all.push(Context { space, opens });
        }
        all
    }

    /// Declarations with a full name that a file sees.
    fn declared(&self, from: usize, name: &str, protected: bool, see: See) -> Vec<Declaration<'a>> {
        let all = self.declarations.get(name).into_iter();
        let all = all.flat_map(Declarations::iter);
        let mut found: Vec<_> = all
            .filter(|d| {
                (protected || !d.protected)
                    && see.not != address(d.node)
                    && if d.file as usize == from {
                        see.before.is_none_or(|line| {
                            d.node["startLine"].as_u64().is_some_and(|l| l <= line)
                        })
                    } else {
                        !d.private && self.seen[from].has(d.file as usize)
                    }
            })
            .copied()
            .collect();
        for (file, old) in self.exports.get(name).into_iter().flatten() {
            if self.sees(from, *file) {
                let old = self.declarations.get(old).into_iter();
                let old = old.flat_map(Declarations::iter);
                found.extend(old.filter(|d| self.sees(from, d.file as usize)).copied());
            }
        }
        found.sort_by_key(|d| std::ptr::from_ref(d.node).addr());
        found.dedup_by_key(|d| std::ptr::from_ref(d.node).addr());
        found
    }

    /// What a written name means, and how many of its last parts are projections.
    fn lookup(
        &self,
        from: usize,
        context: &Context,
        name: &str,
        see: See,
    ) -> (Vec<Declaration<'a>>, usize) {
        let (name, rooted) = match name.strip_prefix("_root_.") {
            Some(name) => (name, true),
            None => (name, false),
        };
        let mut id = name;
        let mut parts = 0;
        loop {
            let dotted = id.contains('.');
            let mut around = (!rooted).then_some(context.space);
            while let Some(space) = around.filter(|s| !s.is_empty()) {
                let found = self.declared(from, &join(space, id), dotted, see);
                if !found.is_empty() {
                    return (found, parts);
                }
                around = outer(space);
            }
            let mut found = self.declared(from, id, dotted, see);
            // A full name with dots goes before `open`.
            if found.is_empty() || !dotted {
                for open in context.opens.iter().filter(|_| !rooted) {
                    let own = match &**open {
                        Open::All(space) => self.declared(from, &join(space, id), dotted, see),
                        Open::Except(space, names) if !names.contains(&id) => {
                            self.declared(from, &join(space, id), dotted, see)
                        }
                        Open::Named(name, full) if *name == id => full
                            .iter()
                            .flat_map(|f| self.declared(from, f, true, see))
                            .collect(),
                        Open::Named(name, full) => {
                            match id.strip_prefix(name).and_then(|r| r.strip_prefix('.')) {
                                Some(rest) => {
                                    let names = full.iter().map(|f| join(f, rest));
                                    names
                                        .flat_map(|f| self.declared(from, &f, true, see))
                                        .collect()
                                }
                                None => Vec::new(),
                            }
                        }
                        Open::Except(..) | Open::Scoped(_) => Vec::new(),
                    };
                    for own in own {
                        if !found.iter().any(|f| std::ptr::eq(f.node, own.node)) {
                            found.push(own);
                        }
                    }
                }
            }
            if !found.is_empty() {
                return (found, parts);
            }
            let Some((rest, _)) = id.rsplit_once('.') else {
                return (Vec::new(), 0);
            };
            id = rest;
            parts += 1;
        }
    }

    /// What a notation stands for: its value, and where that is written.
    fn notation(
        &self,
        from: usize,
        context: &Context,
        text: &str,
        whole: bool,
    ) -> Option<(usize, &'a Value)> {
        let mut found: Option<(usize, &'a Value)> = None;
        for (file, notation) in self.notations.get(text)? {
            let space = self.contexts[*file]
                .get(notation[6].as_u64()? as usize)?
                .space;
            let within = |inner: &str| {
                inner
                    .strip_prefix(space)
                    .is_some_and(|r| r.is_empty() || r.starts_with('.'))
            };
            let holds = self.sees(from, *file)
                && (notation[1] == "whole") == whole
                && match notation[5].as_str() {
                    Some("local") => from == *file,
                    Some("scoped") => {
                        within(context.space)
                            || context.opens.iter().any(|o| match &**o {
                                Open::All(open) | Open::Except(open, _) | Open::Scoped(open) => {
                                    within(open)
                                }
                                Open::Named(..) => false,
                            })
                    }
                    _ => true,
                };
            if holds {
                if found.is_some_and(|(_, f)| f[3] != notation[3]) {
                    return None;
                }
                found = Some((*file, notation));
            }
        }
        found
    }

    /// The type that a head means: a name, or operators with a space in front of each.
    fn head(&self, at: Place, head: &'a Value, see: See, depth: usize) -> Option<Type<'a>> {
        let depth = depth.checked_sub(1)?;
        let (from, context) = (at.0, &self.contexts[at.0][at.1]);
        let inner = head[1]
            .as_str()
            .map(|_| &head[1])
            .or_else(|| head[1].is_array().then_some(&head[1]));
        let inner = inner.map(|i| (at, i, head[2] == true));
        let head = if head.is_array() { &head[0] } else { head };
        if let [_, value, name, _] = list(&head["of"]).collect::<Vec<_>>()[..] {
            // `x.T`
            let of = self.value(at, value, see, depth)?;
            let found = self.member(from, &of, name.as_str()?, see, depth)?;
            return found.parent.is_none().then_some(Type {
                node: Some(found.of),
                names: Vec::new(),
                inner,
            });
        }
        let head = head.as_str().filter(|h| !h.is_empty())?;
        let inside = |file: usize, notation: &'a Value| {
            self.head(
                Place(file, notation[6].as_u64()? as usize),
                &notation[3],
                See::default(),
                depth,
            )
        };
        if !head.starts_with(' ') {
            if let Some((file, notation)) = self.notation(from, context, head, true) {
                return inside(file, notation);
            }
            let (found, parts) = self.lookup(from, context, head, see);
            if parts == 0 {
                if let [only] = found[..] {
                    return Some(Type {
                        node: Some(only),
                        names: Vec::new(),
                        inner,
                    });
                }
                if !found.is_empty() {
                    return None;
                }
            }
            let mut names = vec![head.strip_prefix("_root_.").unwrap_or(head).to_owned()];
            let mut around = Some(context.space);
            while let Some(space) = around.filter(|s| !s.is_empty()) {
                names.push(join(space, head));
                around = outer(space);
            }
            for open in context.opens.iter() {
                if let Open::All(space) = &**open {
                    names.push(join(space, head));
                }
            }
            names.sort_unstable();
            names.dedup();
            return Some(Type {
                node: None,
                names,
                inner,
            });
        }
        // What follows `A →` is its end, unless an operator there is weaker than the arrow.
        let (head, arrow) = match head.strip_prefix(" →") {
            Some(rest) if rest.starts_with(' ') => (rest, true),
            _ => (head, false),
        };
        // The weakest operator is the outer one.
        let mut weakest: Option<Operator> = None;
        for text in head.split(' ').filter(|t| !t.is_empty()) {
            let (text, touches) = match text.strip_prefix('~') {
                // `[X]` of `R[X]`, or `[` of `R[M]`
                Some(text) if text.starts_with('[') && !self.notations.contains_key(text) => {
                    ("[", true)
                }
                Some(text) => (text, true),
                None => (text, false),
            };
            let (strength, left, own) = match operator(text) {
                Some((strength, name)) => (
                    if touches { 1024 } else { strength },
                    strength == 65,
                    (name, None),
                ),
                None => match self.notation(from, context, text, false) {
                    Some((file, n)) => (n[2].as_u64()?, n[1] == "infixl", ("", Some((file, n)))),
                    // From Batteries, which is seldom a part of the project.
                    None if text == "≃" => (25, true, ("Equiv", None)),
                    None if touches => (1024, false, ("", None)),
                    None => return None,
                },
            };
            if weakest
                .as_ref()
                .is_none_or(|(old, ..)| strength < *old || left && strength == *old)
            {
                weakest = Some((strength, own.0, own.1));
            }
        }
        match weakest? {
            (strength, ..) if arrow && strength < 25 => None,
            (_, _, Some((file, notation))) => inside(file, notation),
            (_, "", None) => None,
            (_, name, None) => Some(Type {
                names: vec![name.to_owned()],
                ..Type::default()
            }),
        }
    }

    /// `x.member` for an `x` of a type, also through `extends` and the value of an `abbrev`.
    fn member(
        &self,
        from: usize,
        of: &Type<'a>,
        member: &str,
        see: See,
        depth: usize,
    ) -> Option<Member<'a>> {
        let depth = depth.checked_sub(1)?;
        let Some(node) = of.node else {
            let mut found = of
                .names
                .iter()
                .flat_map(|name| self.declared(from, &join(name, member), true, see));
            let only = found.next()?;
            return found.next().is_none().then_some(Member {
                of: only,
                parent: None,
            });
        };
        let name = join(&self.name(node)?, member);
        match self.declared(from, &name, true, see)[..] {
            [only] => {
                return Some(Member {
                    of: only,
                    parent: None,
                })
            }
            [] => {}
            _ => return None,
        }
        if node.made > 0 {
            return None;
        }
        if node.node["kind"] == "function" {
            let (file, own) = self.type_of(&node)?;
            // `abbrev T := U`
            let value = if own.value.is_array() {
                &own.value[0]
            } else {
                own.value
            };
            value.as_str().filter(|v| !v.starts_with('='))?;
            let of = self.head(Place(file, own.context), value, See::default(), depth)?;
            return self.member(from, &of, member, see, depth);
        }
        if !matches!(node.node["kind"].as_str(), Some("struct" | "trait")) {
            return None;
        }
        let file = self.files[node.file as usize];
        let mut found: Option<Member<'a>> = None;
        let mut earlier: Vec<&'a str> = Vec::new();
        let mut unknown = false;
        let parents = list(&file["unresolvedReferences"])
            .filter(|r| r["referenceKind"] == "extends" && r["fromNodeId"] == node.node["id"]);
        for parent in parents {
            let place = Place(node.file as usize, parent["context"].as_u64()? as usize);
            let written = parent["head"].as_str()?;
            let parent = self.head(place, &parent["head"], See::default(), depth)?;
            // `x.toParent`
            let own = parent
                .node
                .and_then(|n| self.name(n))
                .or_else(|| parent.names.first().cloned());
            if member
                .strip_prefix("to")
                .is_some_and(|m| own.is_some_and(|o| o.rsplit('.').next() == Some(m)))
            {
                return Some(Member {
                    of: node,
                    parent: parent.node,
                });
            }
            let mut fields = Vec::new();
            self.all_fields(&parent, &mut fields, depth);
            if parent.node.is_none() {
                fields.push(written);
            }
            // The fields of an unknown parent can be those of this one.
            if unknown && fields.contains(&member) {
                return None;
            }
            unknown |= parent.node.is_none();
            // The fields of a parent that shares one with those before it are copied.
            let copied = fields.iter().any(|f| earlier.contains(f));
            if copied && found.is_none() && fields.contains(&member) && !earlier.contains(&member) {
                return Some(Member {
                    of: node,
                    parent: None,
                });
            }
            earlier.append(&mut fields);
            if let Some(own) = self
                .member(from, &parent, member, see, depth)
                .filter(|_| found.is_none() || !copied)
            {
                if found
                    .as_ref()
                    .is_some_and(|f| !std::ptr::eq(f.of.node, own.of.node))
                {
                    return None;
                }
                found = Some(own);
            }
        }
        found
    }

    /// Names of the fields of a structure and its parents.
    fn all_fields(&self, of: &Type<'a>, out: &mut Vec<&'a str>, depth: usize) {
        let Some((node, depth)) = of.node.zip(depth.checked_sub(1)) else {
            return;
        };
        let Some(own) = self.name(node) else { return };
        out.extend(self.fields.get(&own).into_iter().flatten().copied());
        let parents = list(&self.files[node.file as usize]["unresolvedReferences"])
            .filter(|r| r["referenceKind"] == "extends" && r["fromNodeId"] == node.node["id"]);
        for parent in parents {
            let place = Place(
                node.file as usize,
                parent["context"].as_u64().unwrap_or_default() as usize,
            );
            let written = &parent["head"];
            match self.head(place, written, See::default(), depth) {
                Some(parent) if parent.node.is_some() => self.all_fields(&parent, out, depth),
                // The name of an unknown one stands for its fields.
                _ => out.extend(written.as_str()),
            }
        }
    }

    /// Full name of a declaration.
    fn name(&self, of: Declaration<'a>) -> Option<String> {
        match of.made {
            0 => full(of.node),
            number => Some(self.made[number as usize - 1].0.clone()),
        }
    }

    /// `A.f_x` that an attribute of `A.f` makes, such as `simps` or `reassoc`.
    fn shorter(
        &self,
        from: usize,
        context: &Context,
        name: &str,
        parts: usize,
        see: See,
    ) -> Option<Declaration<'a>> {
        // Up to the first part that is not declared.
        let end = name
            .rmatch_indices('.')
            .map(|(at, _)| at)
            .nth(parts.wrapping_sub(1).min(name.len()).saturating_sub(1));
        let name = if parts > 1 { &name[..end?] } else { name };
        let start = name.rfind('.').map_or(0, |at| at + 1);
        for (at, _) in name[start..].rmatch_indices('_') {
            let (short, end) = (&name[..start + at], &name[start + at + 1..]);
            if short.len() == start {
                break;
            }
            let (found, 0) = self.lookup(from, context, short, see) else {
                continue;
            };
            let [only] = found[..] else { continue };
            let ends = self.longer.get(&address(only.node)).copied();
            let ends = ends.or_else(|| self.longer_names.get(&self.name(only)?).copied());
            if list(ends.unwrap_or(&Value::Null)).any(|e| e == "" || e == end) {
                return Some(only);
            }
        }
        None
    }

    /// The type of a declaration that is applied to a number of arguments.
    fn result(&self, of: &Member<'a>, args: u64, depth: usize) -> Option<Type<'a>> {
        let depth = depth.checked_sub(1)?;
        if of.parent.is_some() {
            return Some(Type {
                node: of.parent,
                ..Type::default()
            });
        }
        if of.of.made > 0 {
            // The names in the type are translated as well.
            let dual = self.made[of.of.made as usize - 1].1;
            let source = Member {
                of: Declaration { made: 0, ..of.of },
                parent: None,
            };
            let mut of = self.result(&source, args, depth)?;
            let new = |name: &String| self.translations[usize::from(dual)].get(name);
            if let Some(name) = of.node.and_then(|n| self.name(n)).as_ref().and_then(new) {
                of.node = Some(self.declarations.get(name)?.first);
            }
            for name in &mut of.names {
                if let Some(new) = new(name) {
                    new.clone_into(name);
                }
            }
            of.inner = None;
            return Some(of);
        }
        let (file, own) = self.type_of(&of.of)?;
        let place = Place(file, own.context);
        if let Some(same) = own.value.as_str().and_then(|v| v.strip_prefix('=')) {
            let same = self.walk(place, same, See::default(), depth)?;
            return self.result(&same, args, depth);
        }
        if !(own.least..=own.least + own.more).contains(&args) {
            return None;
        }
        if own.value.is_array() {
            return self.value(place, &own.value[1], See::default(), depth);
        }
        self.head(place, own.head, See::default(), depth)
    }

    /// The last part of `a.b.c`, where `a` is a declaration and the others are members.
    fn walk(&self, at: Place, name: &str, see: See, depth: usize) -> Option<Member<'a>> {
        let depth = depth.checked_sub(1)?;
        let from = at.0;
        let (found, parts) = self.lookup(from, &self.contexts[from][at.1], name, see);
        let [only] = found[..] else { return None };
        let mut now = Member {
            of: only,
            parent: None,
        };
        let mut names: Vec<&str> = name.rsplit('.').take(parts).collect();
        while let Some(name) = names.pop() {
            let of = self.result(&now, self.itself(&now, only), depth)?;
            now = self.member(from, &of, name, see, depth)?;
        }
        Some(now)
    }

    /// `x` in `x.f` is an argument of `f`, unless `f` is a field.
    fn itself(&self, of: &Member<'a>, first: Declaration<'a>) -> u64 {
        u64::from(of.of.node["kind"] == "function" && !std::ptr::eq(of.of.node, first.node))
    }

    /// The type of a value, from what the reader knows about it.
    fn value(&self, at: Place, of: &'a Value, see: See, depth: usize) -> Option<Type<'a>> {
        let depth = depth.checked_sub(1)?;
        let args = of[3].as_u64();
        match of[0].as_str()? {
            "type" => {
                let (explicit, args) = (of[1].as_u64()?, args?);
                match args.cmp(&explicit) {
                    std::cmp::Ordering::Equal => self.head(at, &of[2], see, depth),
                    std::cmp::Ordering::Less => Some(Type {
                        names: vec!["Function".to_owned()],
                        ..Type::default()
                    }),
                    std::cmp::Ordering::Greater => None,
                }
            }
            "call" => {
                let args = of[2].as_u64()?;
                let found = self.walk(at, of[1].as_str()?, see, depth)?;
                let own = self
                    .lookup(at.0, &self.contexts[at.0][at.1], of[1].as_str()?, see)
                    .0;
                let itself = self.itself(&found, *own.first()?);
                self.result(&found, args + itself, depth)
            }
            "member" => {
                let inner = self.value(at, &of[1], see, depth)?;
                let found = self.member(at.0, &inner, of[2].as_str()?, see, depth)?;
                let itself = u64::from(found.of.node["kind"] == "function");
                self.result(&found, args? + itself, depth)
            }
            "inner" => {
                let (place, inner, only) = self.value(at, &of[1], see, depth)?.inner?;
                // The elements of a collection with two arguments are pairs.
                (only || of[2] != true).then(|| {
                    self.head(
                        place,
                        inner,
                        if place.0 == at.0 { see } else { See::default() },
                        depth,
                    )
                })?
            }
            _ => None,
        }
    }

    /// The declaration of a full name that the compiler found in a module. `None` if it is
    /// not there any more, or not in this project.
    fn compiled(&self, from: usize, name: &str, module: &str) -> Option<&'a Value> {
        let path = module_path(module);
        let find = |name: &str| {
            let mut found = self.declared(from, name, true, See::default());
            if found.len() > 1 {
                found.retain(|d| {
                    let own = d.node["filePath"].as_str().unwrap_or_default();
                    own.strip_suffix(&*path).is_some_and(whole_root)
                });
            }
            let [only] = found[..] else { return None };
            Some(only)
        };
        if let Some(only) = find(name) {
            return Some(only.node);
        }
        let (of, last) = name.rsplit_once('.').unwrap_or(("", name));
        // What the compiler makes for a declaration is not written anywhere.
        if generated(last) || derived(last) {
            return Some(find(of)?.node);
        }
        // `x.toParent`
        if last
            .strip_prefix("to")
            .is_some_and(|parent| !parent.is_empty())
        {
            let owner =
                find(of).filter(|d| matches!(d.node["kind"].as_str(), Some("struct" | "trait")));
            if let Some(owner) = owner {
                return Some(owner.node);
            }
        }
        // `f_x` that an attribute of `f` makes
        let start = name.len() - last.len();
        for (at, _) in last.rmatch_indices('_').filter(|(at, _)| *at > 0) {
            let Some(only) = find(&name[..start + at]) else {
                continue;
            };
            let ends = self.longer.get(&address(only.node)).copied();
            let ends = ends.or_else(|| self.longer_names.get(&self.name(only)?).copied());
            let end = &last[at + 1..];
            if list(ends.unwrap_or(&Value::Null)).any(|e| e == "" || e == end) {
                return Some(only.node);
            }
        }
        None
    }

    pub fn resolve(&self, path: &str, site: &'a Value) -> Option<Hit<'a>> {
        let from = *self.places.get(path)?;
        let name = site["referenceName"].as_str()?;
        if site["referenceKind"] == "imports" {
            let at = list(&self.files[from]["lean"]["imports"]).position(|i| i[0] == name)?;
            let file = self.imports[from][at].as_ref()?.file;
            return nodes(self.files[file])
                .find(|n| n["kind"] == "file")
                .map(Hit::imported);
        }
        if let Some(module) = site["module"].as_str() {
            return self.compiled(from, name, module).map(Hit::compiled);
        }
        let place = Place(from, site["context"].as_u64()? as usize);
        let context = self.contexts[from].get(place.1)?;
        if site["referenceKind"] == "extends" {
            return Some(Hit::qualified(
                self.head(place, &site["head"], See::default(), DEPTH)?
                    .node?
                    .node,
            ));
        }
        let own = site["not"]
            .as_u64()
            .map(|i| &self.files[from]["nodes"][i as usize]);
        let see = See {
            before: site["before"].as_u64(),
            not: own.map_or(0, address),
        };
        let hit = |node: &'a Value| Some(Hit::qualified(node));
        let of = &site["of"];
        match of[0].as_str() {
            None => {}
            Some("space") => {
                let spaces = self.spaces_of(from, context.space, of[1].as_str()?, &context.opens);
                let found = spaces
                    .iter()
                    .flat_map(|s| self.declared(from, &join(s, name), true, see));
                let found: Vec<_> = found.collect();
                let [only] = found[..] else { return None };
                return hit(only.node);
            }
            Some("path") => {
                let whole = of[1].as_str()?;
                if self.lookup(from, context, whole, see).1 == 0 {
                    return None;
                }
                return hit(self.walk(place, whole, see, DEPTH)?.of.node);
            }
            Some(_) => {
                let of = self.value(place, of, see, DEPTH)?;
                let found = self.member(from, &of, name, see, DEPTH)?.of.node;
                return hit(found)
                    .filter(|_| site["pattern"] != true || found["kind"] == "enum_member");
            }
        }
        if let Some((file, notation)) = self.notation(from, context, name, true) {
            if notation[4] != true {
                return None;
            }
            let context = &self.contexts[file][notation[6].as_u64()? as usize];
            let (found, 0) = self.lookup(file, context, notation[3].as_str()?, See::default())
            else {
                return None;
            };
            let [only] = found[..] else { return None };
            return hit(only.node);
        }
        // `ℝ` of `ℝ⁻¹`
        let end = name.char_indices().nth(1).map_or(name.len(), |(at, _)| at);
        let symbols = !name.is_ascii()
            && name[end..].starts_with(|c: char| {
                !c.is_alphanumeric() && !matches!(c, '.' | '_' | '\'' | '!' | '?' | '₀'..='₉')
            });
        let name = if symbols && name.chars().nth(1) != Some('.') {
            &name[..end]
        } else {
            name
        };
        let (found, parts) = self.lookup(from, context, name, see);
        if found.is_empty() || parts > 0 {
            if let Some(only) = self.shorter(from, context, name, parts, see) {
                return hit(only.node);
            }
        }
        let [only] = found[..] else { return None };
        let kind = only.node["kind"].as_str()?;
        if site["pattern"] == true && kind != "enum_member" {
            return None;
        }
        // A type has no projections, but the compiler makes some declarations for it.
        let last = name
            .rsplit('.')
            .nth(parts.saturating_sub(1))
            .unwrap_or(name);
        if parts > 0 && matches!(kind, "struct" | "trait" | "enum") && !generated(last) {
            return None;
        }
        // `A.b` of a namespace `A` can also be a declaration that is not known here.
        if parts > 0 && kind == "function" && !common(last) {
            let space = &name[..name.len()
                - name
                    .rsplit('.')
                    .take(parts)
                    .map(|p| p.len() + 1)
                    .sum::<usize>()];
            let known = self.is_space(from, &full(only.node)?)
                || space.starts_with(char::is_uppercase) && !space.contains('.');
            if known && self.walk(place, name, see, DEPTH).is_none() {
                return None;
            }
        }
        Some(Hit::qualified(only.node))
    }
}

/// Members of the types that most theorems have.
fn common(name: &str) -> bool {
    matches!(
        name,
        "symm"
            | "trans"
            | "mp"
            | "mpr"
            | "le"
            | "lt"
            | "ne"
            | "ge"
            | "gt"
            | "not"
            | "elim"
            | "left"
            | "right"
            | "comp"
            | "eq"
            | "subset"
    )
}

fn address(node: &Value) -> usize {
    std::ptr::from_ref(node).addr()
}

#[cfg(test)]
mod tests;
