// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Objective-C messages, classes and functions, resolved by receiver type.
//!
//! `facts` reads each file once. Class names are global, so `Index` joins the
//! interfaces, categories and implementations of a class from all files and
//! searches a selector up to the last known superclass. A message needs a
//! receiver with a known class: `self`, `super`, a class name, or a value with a
//! declared type. Messages to `id` and selectors with two bodies stay unresolved.

use super::{file_path_hit, nodes, ranked, Files, Hit, Names, Resolver};
use crate::value::Value;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

mod facts;
mod prepare;
#[cfg(test)]
mod tests;
pub(crate) use facts::annotate;
pub(crate) use prepare::prepare;

const MAX_DEPTH: usize = 24;
const MAX_NESTING: usize = 48;

/// Superclasses in Apple frameworks. Projects add categories to these classes.
const SYSTEM: &[(&str, &str)] = &[
    ("NSControl", "NSView"),
    ("NSImageView", "NSControl"),
    ("NSButton", "NSControl"),
    ("NSTextField", "NSControl"),
    ("NSView", "NSResponder"),
    ("NSWindow", "NSResponder"),
    ("NSViewController", "NSResponder"),
    ("NSMutableArray", "NSArray"),
    ("NSMutableData", "NSData"),
    ("NSMutableDictionary", "NSDictionary"),
    ("NSMutableSet", "NSSet"),
    ("NSMutableString", "NSString"),
    ("NSMutableURLRequest", "NSURLRequest"),
    ("NSHTTPURLResponse", "NSURLResponse"),
    ("UIActivityIndicatorView", "UIView"),
    ("UIButton", "UIControl"),
    ("UICollectionView", "UIScrollView"),
    ("UICollectionViewCell", "UIView"),
    ("UIControl", "UIView"),
    ("UIImageView", "UIView"),
    ("UILabel", "UIView"),
    ("UINavigationController", "UIViewController"),
    ("UIProgressView", "UIView"),
    ("UIRefreshControl", "UIControl"),
    ("UIResponder", "NSObject"),
    ("UIScrollView", "UIView"),
    ("UISlider", "UIControl"),
    ("UISwitch", "UIControl"),
    ("UITableView", "UIScrollView"),
    ("UITableViewCell", "UIView"),
    ("UITableViewController", "UIViewController"),
    ("UITextField", "UIControl"),
    ("UITextView", "UIScrollView"),
    ("UIView", "UIResponder"),
    ("UIViewController", "UIResponder"),
    ("UIWindow", "UIView"),
];

/// (file, position in the facts)
type Id = (usize, usize);

#[derive(Clone, Debug, PartialEq)]
enum Ty<'a> {
    Unknown,
    /// Object of a class, with the types of its elements.
    Object(&'a str, Vec<Ty<'a>>),
    Class(&'a str),
}

#[derive(Clone, Copy)]
enum Found<'a> {
    /// The body, and the file and facts for the type of the result.
    Here(Option<&'a Value>, usize, &'a Value),
    Missing,
    Open,
}

struct File<'a> {
    path: &'a str,
    facts: &'a Value,
    nodes: HashMap<(u64, u64), &'a Value>,
    /// Names of imported files, without directories.
    imports: HashSet<&'a str>,
}

/// What the project declares.
pub(super) struct Tables<'a> {
    files: Vec<File<'a>>,
    paths: HashMap<&'a str, usize>,
    classes: HashMap<&'a str, Vec<Id>>,
    functions: HashMap<&'a str, Vec<Id>>,
    typedefs: HashMap<&'a str, Vec<Id>>,
    /// Headers of all languages: one without a class counts as C.
    headers: Names<'a>,
    /// Names of macros with parameters.
    macros: HashSet<&'a str>,
}

/// What one thread found out.
#[derive(Default)]
pub(super) struct State<'a> {
    types: RefCell<HashMap<Id, (Ty<'a>, bool)>>,
    nesting: Cell<usize>,
}

pub(super) type Index<'a> = Resolver<Tables<'a>, State<'a>>;

impl super::State for State<'_> {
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

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Selector that `object.name = value` sends.
fn setter(name: &str) -> String {
    let mut letters = name.chars();
    let first = letters
        .next()
        .map_or(String::new(), |c| c.to_uppercase().to_string());
    format!("set{first}{}:", letters.as_str())
}

impl<'a> Index<'a> {
    pub(super) fn new(all: &'a Files) -> Self {
        let mut index = Self::over(Arc::new(Tables {
            files: Vec::new(),
            paths: HashMap::new(),
            classes: HashMap::new(),
            functions: HashMap::new(),
            typedefs: HashMap::new(),
            headers: Names::default(),
            macros: HashSet::new(),
        }));
        for node in all.values().flat_map(nodes).filter(|n| n["kind"] == "file") {
            if let Some(name) = node["name"].as_str().filter(|name| name.ends_with(".h")) {
                index.headers.slot(name).push(node);
            }
        }
        for (path, file) in all.iter().filter(|(_, file)| file["objc"].is_object()) {
            let id = index.files.len();
            let facts = &file["objc"];
            index.paths.insert(path, id);
            for (at, class) in rows(&facts["classes"]).enumerate() {
                index
                    .classes
                    .entry(text(&class["n"]))
                    .or_default()
                    .push((id, at));
            }
            for (at, function) in rows(&facts["functions"]).enumerate() {
                index
                    .functions
                    .entry(text(&function["n"]))
                    .or_default()
                    .push((id, at));
            }
            index.macros.extend(rows(&facts["macros"]).map(text));
            for (name, row) in facts["typedefs"].as_object().into_iter().flatten() {
                index
                    .typedefs
                    .entry(name)
                    .or_default()
                    .push((id, number(row)));
            }
            let mut places = HashMap::new();
            for node in
                nodes(file).filter(|n| !matches!(n["kind"].as_str(), Some("file" | "import")))
            {
                if let Some(place) = node["startLine"].as_u64().zip(node["startColumn"].as_u64()) {
                    places.entry(place).or_insert(node);
                }
            }
            let imports = rows(&file["unresolvedReferences"])
                .filter(|site| site["referenceKind"] == "imports");
            let imports = imports
                .map(|site| base(text(&site["referenceName"])))
                .collect();
            index.files.push(File {
                path,
                facts,
                nodes: places,
                imports,
            });
        }
        index
    }

    fn class(&self, (file, at): Id) -> &'a Value {
        &self.files[file].facts["classes"][at]
    }

    /// Bodies of a class. A protocol can have the same name.
    fn bodies(&self, name: &str, protocol: bool) -> impl Iterator<Item = (Id, &'a Value)> + '_ {
        let ids = self.classes.get(name).into_iter().flatten();
        ids.map(|&id| (id, self.class(id)))
            .filter(move |(_, class)| (class["k"] == "protocol") == protocol)
    }

    fn superclass(&self, name: &str) -> Option<&'a str> {
        let own = self
            .bodies(name, false)
            .find_map(|(_, class)| class["sup"].as_str());
        own.or_else(|| {
            SYSTEM
                .iter()
                .find(|(class, _)| *class == name)
                .map(|(_, base)| *base)
        })
    }

    /// Search a selector from a class upwards.
    fn method(&self, class: &str, selector: &str, single: bool) -> Found<'a> {
        let list = if single { "s" } else { "m" };
        let mut next = Some(class);
        let mut declared = Found::Missing;
        for _ in 0..MAX_DEPTH {
            let Some(name) = next else { break };
            let mut found = Found::Missing;
            for ((file, _), body) in self.bodies(name, false) {
                let Some(method) = body[list].get(selector) else {
                    continue;
                };
                if method["many"] == true {
                    return Found::Open;
                }
                match (&found, self.node(file, method)) {
                    (Found::Missing, node) => found = Found::Here(node, file, method),
                    (Found::Here(None, ..), node @ Some(_)) => {
                        found = Found::Here(node, file, method)
                    }
                    (_, None) => {}
                    _ => return Found::Open,
                }
            }
            if !matches!(found, Found::Missing) {
                return found;
            }
            // Protocols declare methods whose bodies are elsewhere.
            if matches!(declared, Found::Missing) {
                declared = self
                    .bodies(name, false)
                    .flat_map(|(_, body)| rows(&body["pro"]))
                    .map(|protocol| self.promised(text(protocol), selector, list, 0))
                    .find(|found| !matches!(found, Found::Missing))
                    .unwrap_or(Found::Missing);
            }
            next = self.superclass(name);
        }
        declared
    }

    fn promised(&self, protocol: &str, selector: &str, list: &str, depth: usize) -> Found<'a> {
        for ((file, _), body) in self.bodies(protocol, true) {
            if let Some(method) = body[list].get(selector) {
                return Found::Here(None, file, method);
            }
            for above in rows(&body["pro"]).filter(|_| depth < MAX_DEPTH) {
                let found = self.promised(text(above), selector, list, depth + 1);
                if !matches!(found, Found::Missing) {
                    return found;
                }
            }
        }
        Found::Missing
    }

    /// Type of a property or variable in a class.
    fn member(&self, class: &str, name: &str, lists: &[&str]) -> Option<Ty<'a>> {
        let mut next = Some(class);
        for _ in 0..MAX_DEPTH {
            let class = next?;
            for ((file, _), body) in self.bodies(class, false) {
                if let Some(row) = lists.iter().find_map(|list| body[*list].get(name)) {
                    return Some(self.ty((file, number(row))));
                }
            }
            for protocol in self
                .bodies(class, false)
                .flat_map(|(_, body)| rows(&body["pro"]))
            {
                for ((file, _), body) in self.bodies(text(protocol), true) {
                    if let Some(row) = body["p"].get(name).filter(|_| lists.contains(&"p")) {
                        return Some(self.ty((file, number(row))));
                    }
                }
            }
            next = self.superclass(class);
        }
        None
    }

    fn node(&self, file: usize, row: &Value) -> Option<&'a Value> {
        let place = (row["l"][0].as_u64()?, row["l"][1].as_u64()?);
        self.files[file].nodes.get(&place).copied()
    }

    /// The function with a body in this file, or the only one that is not static
    /// and that an imported header declares.
    fn function(&self, file: usize, name: &str) -> Option<Id> {
        let all = self.functions.get(name)?;
        let row = |id: &Id| &self.files[id.0].facts["functions"][id.1];
        let bodies: Vec<_> = all.iter().filter(|id| row(id)["l"].is_array()).collect();
        let own: Vec<_> = bodies.iter().filter(|id| id.0 == file).collect();
        if !own.is_empty() {
            return (own.len() == 1).then(|| **own[0]);
        }
        let seen = |id: &Id| {
            id.0 == file
                || self.files[file]
                    .imports
                    .contains(base(self.files[id.0].path))
        };
        if !all.iter().any(seen) {
            return None;
        }
        let open: Vec<_> = bodies
            .into_iter()
            .filter(|id| row(id)["st"] != true || seen(id))
            .collect();
        match open[..] {
            [id] => Some(*id),
            _ => None,
        }
    }

    // Types

    fn ty(&self, id: Id) -> Ty<'a> {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        if let Some((known, cyclic)) = self.state.types.borrow().get(&id) {
            self.meets(*cyclic);
            return known.clone();
        }
        if self.state.nesting.get() >= MAX_NESTING {
            self.ordered.set(true);
            return Ty::Unknown;
        }
        self.state
            .types
            .borrow_mut()
            .insert(id, (Ty::Unknown, true));
        self.state.nesting.set(self.state.nesting.get() + 1);
        let (ty, cyclic) = self.watched(|| self.compute(id));
        self.state.nesting.set(self.state.nesting.get() - 1);
        let known = (ty.clone(), cyclic);
        self.state.types.borrow_mut().insert(id, known);
        ty
    }

    fn compute(&self, (file, at): Id) -> Ty<'a> {
        let facts = self.files[file].facts;
        let row = &facts["types"][at];
        let part = |n: usize| self.ty((file, number(&row[n])));
        let own = |n: usize| text(&facts["classes"][number(&row[n])]["n"]);
        let me = |name: &'a str| {
            if row[2] == true {
                Ty::Class(name)
            } else {
                Ty::Object(name, Vec::new())
            }
        };
        match text(&row[0]) {
            "C" => {
                let name = text(&row[1]);
                match self.typedefs.get(name).map(Vec::as_slice) {
                    Some([one]) if !self.classes.contains_key(name) => self.ty(*one),
                    Some(_) if !self.classes.contains_key(name) => Ty::Unknown,
                    _ => Ty::Object(name, Vec::new()),
                }
            }
            "G" => Ty::Object(
                text(&row[1]),
                rows(&row[2]).map(|n| self.ty((file, number(n)))).collect(),
            ),
            "self" => me(own(1)),
            "super" => self.superclass(own(1)).map_or(Ty::Unknown, me),
            "V" => {
                let name = text(&row[2]);
                let member = row[1]
                    .as_u64()
                    .and_then(|_| self.member(own(1), name, &["iv"]));
                // A property has a variable with an underscore.
                let property = || {
                    let class = row[1].as_u64().map(|_| own(1))?;
                    self.member(class, name.strip_prefix('_')?, &["p"])
                };
                match member.or_else(property) {
                    Some(ty) => ty,
                    None if name.starts_with(char::is_uppercase) => Ty::Class(name),
                    None => Ty::Unknown,
                }
            }
            "P" => self
                .member(own(1), text(&row[2]), &["p"])
                .unwrap_or(Ty::Unknown),
            "I" | "D" => match part(1) {
                Ty::Object(class, _) => {
                    let name = text(&row[2]);
                    let lists: &[&str] = if row[0] == "I" { &["iv"] } else { &["p"] };
                    match self.member(class, name, lists) {
                        Some(ty) => ty,
                        None if row[0] == "D" => self.sent(&part(1), name),
                        None => Ty::Unknown,
                    }
                }
                object @ Ty::Class(_) => self.sent(&object, text(&row[2])),
                Ty::Unknown => Ty::Unknown,
            },
            "M" => self.sent(&part(1), text(&row[2])),
            "E" => match part(1) {
                Ty::Object(_, parts) => parts.last().cloned().unwrap_or(Ty::Unknown),
                _ => Ty::Unknown,
            },
            "F" => match self.function(file, text(&row[1])) {
                Some((file, at)) => {
                    self.ty((file, number(&self.files[file].facts["functions"][at]["t"])))
                }
                None => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    /// Result of a message.
    fn sent(&self, object: &Ty<'a>, selector: &str) -> Ty<'a> {
        let (class, single) = match object {
            Ty::Object(class, _) => (*class, false),
            Ty::Class(class) => (*class, true),
            Ty::Unknown => return Ty::Unknown,
        };
        let instance = || {
            if single {
                Ty::Object(class, Vec::new())
            } else {
                object.clone()
            }
        };
        match self.method(class, selector, single) {
            Found::Here(_, file, method) => {
                let row = number(&method["t"]);
                if self.files[file].facts["types"][row][0] == "it" {
                    return instance();
                }
                match self.ty((file, row)) {
                    // `- (id)init`
                    Ty::Unknown if selector.starts_with("init") => instance(),
                    ty => ty,
                }
            }
            Found::Open => Ty::Unknown,
            Found::Missing => match selector {
                "class" => Ty::Class(class),
                "alloc" | "new" if single => instance(),
                "self" | "retain" | "autorelease" | "copy" => object.clone(),
                "firstObject" | "lastObject" | "anyObject" | "objectAtIndex:" | "objectForKey:" => {
                    match object {
                        Ty::Object(_, parts) => parts.last().cloned().unwrap_or(Ty::Unknown),
                        _ => Ty::Unknown,
                    }
                }
                _ if selector.starts_with("init") && !single => instance(),
                // `sharedInstance` in a library can return anything.
                _ => Ty::Unknown,
            },
        }
    }

    // Sites

    /// The interface of a class, before its categories.
    /// The kernel misses interfaces after some macros. The extension or
    /// implementation is then the only node.
    /// A class in this file comes before others of its name.
    fn class_node(&self, at: usize, name: &str, protocol: bool) -> Option<&'a Value> {
        let find = |kinds: &[&str]| -> Vec<_> {
            self.bodies(name, protocol)
                .filter(|(_, class)| kinds.contains(&text(&class["k"])))
                .filter_map(|((file, _), class)| Some((file, self.node(file, class)?)))
                .filter(|(_, node)| node["name"] == name)
                .collect()
        };
        let kinds: [&[&str]; 3] = [
            &["interface", "protocol"],
            &["extension"],
            &["implementation"],
        ];
        let mut found = kinds
            .iter()
            .map(|kinds| find(kinds))
            .find(|found| !found.is_empty())?;
        if found.len() > 1 && found.iter().any(|f| f.0 == at) {
            found.retain(|f| f.0 == at);
        }
        (found.len() == 1).then(|| found.remove(0).1)
    }

    /// The body for a message, or the property whose accessor it calls.
    fn answer(&self, file: usize, class: &str, selector: &str, single: bool) -> Option<&'a Value> {
        match self.method(class, selector, single) {
            Found::Here(Some(node), ..) => return Some(node),
            Found::Open => return None,
            _ => {}
        }
        let setter = selector
            .strip_prefix("set")
            .and_then(|s| s.strip_suffix(':'))
            .and_then(|s| {
                let first = s.chars().next()?;
                Some(first.to_lowercase().collect::<String>() + &s[first.len_utf8()..])
            });
        let name = setter.as_deref().unwrap_or(selector);
        (!single)
            .then(|| self.property(file, class, name))
            .flatten()
    }

    /// Whether the source has the getter or setter of a property.
    fn written(&self, file: usize, row: usize) -> bool {
        let row = &self.files[file].facts["types"][row];
        let name = text(&row[2]);
        let Ty::Object(class, _) = self.ty((file, number(&row[1]))) else {
            return false;
        };
        let body = |selector: &str| {
            matches!(
                self.method(class, selector, false),
                Found::Here(Some(_), ..)
            )
        };
        body(name) || body(&setter(name))
    }

    /// A declaration in this file comes before others.
    fn property(&self, at: usize, class: &str, name: &str) -> Option<&'a Value> {
        let mut next = Some(class);
        for _ in 0..MAX_DEPTH {
            let class = next?;
            let bodies = self.bodies(class, false);
            let mut declared: Vec<_> = bodies
                .filter(|(_, body)| !body["p"][name].is_null())
                .collect();
            declared.sort_by_key(|((file, _), _)| *file != at);
            let found = declared.into_iter().find_map(|((file, _), _)| {
                // Unfinished code can declare it twice. The map has no order.
                let nodes = self.files[file].nodes.iter().filter(|(_, n)| {
                    n["kind"] == "property"
                        && n["name"] == name
                        && text(&n["qualifiedName"]) == format!("{class}::{name}")
                });
                nodes.min_by_key(|(place, _)| **place).map(|(_, n)| *n)
            });
            if found.is_some() {
                return found;
            }
            next = self.superclass(class);
        }
        None
    }

    fn target(&self, file: usize, at: usize) -> Option<&'a Value> {
        let facts = self.files[file].facts;
        let row = &facts["types"][at];
        match text(&row[0]) {
            "M" => {
                let (class, single) = match self.ty((file, number(&row[1]))) {
                    Ty::Object(class, _) => (class, false),
                    Ty::Class(class) => (class, true),
                    Ty::Unknown => return None,
                };
                self.answer(file, class, text(&row[2]), single)
            }
            // `mas_equalTo(x)` can be a macro with another method behind it.
            "D" | "F"
                if self
                    .macros
                    .contains(text(&row[if row[0] == "D" { 2 } else { 1 }])) =>
            {
                None
            }
            "D" => match self.ty((file, number(&row[1]))) {
                // The property itself comes before a getter that was written for it.
                Ty::Object(class, _) if self.member(class, text(&row[2]), &["p"]).is_some() => {
                    self.property(file, class, text(&row[2]))
                }
                Ty::Object(class, _) => self.answer(file, class, text(&row[2]), false),
                _ => None,
            },
            "W" => match self.ty((file, number(&row[1]))) {
                Ty::Object(class, _) => {
                    let name = text(&row[2]);
                    let property = self.property(file, class, name);
                    property.or_else(|| self.answer(file, class, &setter(name), false))
                }
                _ => None,
            },
            "F" => {
                let (file, at) = self.function(file, text(&row[1]))?;
                // The kernel reports `void (^name)(void)` as a function.
                self.node(file, &self.files[file].facts["functions"][at])
                    .filter(|node| node["name"] == row[1])
            }
            "R" => self.class_node(file, text(&row[1]), true),
            "C" => {
                let name = text(&row[1]);
                // `Class <Protocol> *` can look like a class with a type argument.
                self.class_node(file, name, false)
                    .or_else(|| self.alias(name))
                    .or_else(|| self.class_node(file, name, true))
            }
            "V" => match self.ty((file, at)) {
                Ty::Class(name) => self.class_node(file, name, false),
                _ => None,
            },
            _ => None,
        }
    }

    /// The node of a typedef, by its line.
    fn alias(&self, name: &str) -> Option<&'a Value> {
        let [(file, _)] = self.typedefs.get(name)?[..] else {
            return None;
        };
        let mut found = self.files[file].nodes.values().filter(|n| {
            matches!(n["kind"].as_str(), Some("type_alias" | "enum" | "struct"))
                && text(&n["name"]).trim_matches(['(', '^', '*', ')', ' ']) == name
        });
        let first = found.next();
        first.filter(|_| found.next().is_none()).copied()
    }

    pub(super) fn resolve(
        &self,
        files: &'a Files,
        names: &Names<'a>,
        path: &str,
        site: &Value,
    ) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        let kind = site["referenceKind"].as_str()?;
        let file = *self.paths.get(path)?;
        let node = match kind {
            "imports" => {
                return file_path_hit(&self.headers, path, name)
                    .or_else(|| file_path_hit(names, path, name))
            }
            "extends" => self.class_node(file, name, false)?,
            "implements" => self.class_node(file, name, true)?,
            _ => {
                let row = site["objc"].as_u64()? as usize;
                let node = self.target(file, row)?;
                // Without own code behind it a property is only a value.
                let value = node["kind"] == "property" && super::uses::is_use(site);
                if value && !self.written(file, row) {
                    return None;
                }
                node
            }
        };
        if kind == "function_ref" {
            return Some(Hit {
                node,
                strategy: "function-ref",
                confidence: 0.95,
            });
        }
        if let (Some((receiver, _)), "method") = (name.rsplit_once('.'), text(&node["kind"])) {
            let single = receiver.starts_with(char::is_uppercase) && !receiver.contains(['.', '(']);
            return Some(if single {
                Hit {
                    node,
                    strategy: "qualified-name",
                    confidence: 0.85,
                }
            } else {
                Hit {
                    node,
                    strategy: "instance-method",
                    confidence: 0.8,
                }
            });
        }
        let confidence = match ranked(names, files, path, "objc", site, name) {
            Some((best, confidence)) if best["id"] == node["id"] => confidence,
            _ => 0.9,
        };
        Some(Hit {
            node,
            strategy: "exact-match",
            confidence,
        })
    }
}
