// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Evaluate call shapes from codegraph-kernel/src/tsjs/factory/shape.rs.
//! Every step needs a declaration in the snapshot. A value without one, or
//! alternatives that disagree, leave the call unresolved.
use super::super::{
    factories::{self, Overrides},
    forward::{self, Want},
    identifier, indexed,
    modules::Modules,
    quoted, unique, Files, Imported, Names,
};
use crate::files::FastMap;
use crate::value::Value;
use std::collections::HashMap;

const MAX_DEPTH: usize = 40;

/// A graph node with the file that declares it.
type Place<'a> = (&'a Value, &'a Value);

#[derive(Clone, Debug)]
enum Val<'a> {
    Null,
    Instance(Place<'a>),
    Class(Place<'a>),
    /// A function, method, property or constant.
    Item(Place<'a>),
    Module(&'a Value),
    /// A namespace without a node.
    Space(&'a Value, String),
    /// A method with the class of its receiver, for a result of type `this`.
    Bound(Place<'a>, Place<'a>),
    /// Promise, Array, Set or Map with its arguments.
    Builtin(&'static str, Vec<Option<Val<'a>>>),
    /// A member of a standard library value.
    Method(Box<Val<'a>>, String),
    /// An object or function type, read when a member or result is needed.
    Text(&'a Value, String),
    Object(&'a Value, Value),
}

fn same(a: &Val<'_>, b: &Val<'_>) -> bool {
    match (a, b) {
        (Val::Null, Val::Null) => true,
        (Val::Instance(a), Val::Instance(b))
        | (Val::Class(a), Val::Class(b))
        | (Val::Item(a), Val::Item(b)) => std::ptr::eq(a.1, b.1),
        (Val::Bound(a, x), Val::Bound(b, y)) => std::ptr::eq(a.1, b.1) && std::ptr::eq(x.1, y.1),
        (Val::Module(a), Val::Module(b)) => std::ptr::eq(*a, *b),
        (Val::Builtin(a, x), Val::Builtin(b, y)) => {
            a == b
                && x.len() == y.len()
                && x.iter().zip(y).all(|pair| match pair {
                    (Some(x), Some(y)) => same(x, y),
                    _ => false,
                })
        }
        (Val::Text(f, a), Val::Text(g, b)) => std::ptr::eq(*f, *g) && a == b,
        _ => false,
    }
}

/// What a call reaches, and whether a derived class could replace it.
#[derive(Clone, Copy)]
pub(in super::super) struct Target<'a> {
    pub node: &'a Value,
    pub narrowable: bool,
}

/// `declare module` blocks with their lines, `None` for a repeated name.
pub(in super::super) type Ambient<'a> = HashMap<&'a str, Option<(&'a Value, u64, u64)>>;

pub(in super::super) fn ambient(files: &Files) -> Ambient<'_> {
    let mut ambient = HashMap::new();
    for file in files.values() {
        for block in file["ambient"].as_array().into_iter().flatten() {
            if let (Some(name), Some(start), Some(end)) =
                (block[0].as_str(), block[1].as_u64(), block[2].as_u64())
            {
                ambient
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(Some((file, start, end)));
            }
        }
    }
    ambient
}

pub(in super::super) struct Shapes<'n, 'a> {
    pub names: &'n Names<'a>,
    pub files: &'n Modules<'a>,
    pub overrides: &'n Overrides<'a>,
    pub words: super::Words<'a>,
    ambient: &'n Ambient<'a>,
    /// Of the shapes in one file.
    targets: (*const Value, FastMap<Box<str>, Option<Target<'a>>>),
    lookups: FastMap<(*const Value, String), Option<Val<'a>>>,
    pub memo: super::super::script::Memo<'a>,
}

/// Split at a separator outside brackets, quotes and arrows.
fn split<'t>(text: &'t str, separators: &[char]) -> Vec<&'t str> {
    // Most types are one name.
    if !text.contains(separators) {
        return vec![text];
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let (mut depth, mut quote, mut previous) = (0i32, None, ' ');
    for (i, c) in text.char_indices() {
        if quote.is_none() && depth == 0 && separators.contains(&c) {
            parts.push(&text[start..i]);
            start = i + c.len_utf8();
            previous = c;
            continue;
        }
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => (),
            None => match c {
                '\'' | '"' | '`' => quote = Some(c),
                '(' | '[' | '{' | '<' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                '>' if previous != '=' => depth -= 1,
                _ => (),
            },
        }
        previous = c;
    }
    parts.push(&text[start..]);
    parts
}

/// Text after the bracket that closes the first character.
fn after_brackets(text: &str) -> Option<&str> {
    let (mut depth, mut quote) = (0, None);
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if q == c => quote = None,
            Some(_) => (),
            None => match c {
                '\'' | '"' | '`' => quote = Some(c),
                '(' | '{' | '[' => depth += 1,
                ')' | '}' | ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&text[i + c.len_utf8()..]);
                    }
                }
                _ => (),
            },
        }
    }
    None
}

impl<'n, 'a> Shapes<'n, 'a> {
    pub fn new(
        names: &'n Names<'a>,
        files: &'n Modules<'a>,
        ambient: &'n Ambient<'a>,
        overrides: &'n Overrides<'a>,
    ) -> Self {
        Self {
            names,
            files,
            overrides,
            words: super::Words::default(),
            ambient,
            targets: (std::ptr::null(), FastMap::default()),
            lookups: FastMap::default(),
            memo: Default::default(),
        }
    }

    pub fn file_node(&self, file: &'a Value) -> Option<&'a Value> {
        self.files.outline(file).file(file)
    }

    pub fn target(&mut self, file: &'a Value, shape: &str) -> Option<Target<'a>> {
        if !std::ptr::eq(self.targets.0, file) {
            self.targets = (file, FastMap::default());
        }
        if let Some(found) = self.targets.1.get(shape) {
            return *found;
        }
        let result = serde_json::from_str(shape).ok().and_then(|shape: Value| {
            let node = match self.eval(file, &shape, 0)? {
                Val::Item((_, node)) | Val::Class((_, node)) | Val::Bound((_, node), _) => node,
                _ => return None,
            };
            // Only `this`, a class or a module name cannot be narrowed.
            let narrowable = node["kind"] == "method"
                && shape[0] == "m"
                && !matches!(shape[1][0].as_str(), Some("i" | "c" | "v" | "s"));
            Some(Target { node, narrowable })
        });
        self.targets.1.insert(shape.into(), result);
        result
    }

    pub fn lang(&self, file: &'a Value) -> Option<&'a str> {
        self.file_node(file)?["language"].as_str()
    }

    pub fn module(&self, file: &'a Value, spec: &str) -> Option<&'a Value> {
        let node = self.file_node(file)?;
        let path = node["filePath"].as_str()?;
        // TypeScript can also load a CommonJS file at run time.
        self.files
            .find(path, spec, node["language"].as_str()?)
            .or_else(|| self.files.find(path, spec, "javascript"))
    }

    fn owner(&self, node: &Value) -> Option<&'a Value> {
        self.files.get(node["filePath"].as_str()?)
    }

    /// Declarations in one file by qualified name.
    fn within(&self, file: &'a Value, qualified: &str) -> Vec<&'a Value> {
        let name = qualified.rsplit("::").next().unwrap_or(qualified);
        let outline = self.files.outline(file);
        let Some(path) = outline.file(file).map(|n| &n["filePath"]) else {
            return Vec::new();
        };
        outline
            .named(file, qualified)
            .filter(|n| indexed(n) && n["name"] == name && n["filePath"] == *path)
            .collect()
    }

    fn node(&self, node: &'a Value) -> Option<Val<'a>> {
        let place = (self.owner(node)?, node);
        match node["kind"].as_str()? {
            "class" => Some(Val::Class(place)),
            "function" | "constant" | "variable" | "interface" | "type_alias" | "enum" => {
                Some(Val::Item(place))
            }
            _ => None,
        }
    }

    /// A file-level value or import. Interfaces can share a value's name.
    fn named(&mut self, file: &'a Value, name: &str) -> Option<Val<'a>> {
        let key = (std::ptr::from_ref(file), name.to_owned());
        if let Some(found) = self.lookups.get(&key) {
            return found.clone();
        }
        // A cycle of imports has no declaration.
        self.lookups.insert(key.clone(), None);
        let result = self.find(file, name, Want::Value);
        self.lookups.insert(key, result.clone());
        result
    }

    /// A file-level type or import.
    fn typed(&mut self, file: &'a Value, name: &str) -> Option<Val<'a>> {
        let key = (std::ptr::from_ref(file), format!("type {name}"));
        if let Some(found) = self.lookups.get(&key) {
            return found.clone();
        }
        let result = self.find(file, name, Want::Type);
        self.lookups.insert(key, result.clone());
        result
    }

    fn find(&mut self, file: &'a Value, name: &str, want: Want) -> Option<Val<'a>> {
        let import = unique(self.files.outline(file).bound(file, name));
        let Some((import, original, mode)) = import else {
            let local = self.within(file, name);
            if local.is_empty() && !file["spaces"][name].is_null() {
                return Some(Val::Space(file, name.to_owned()));
            }
            return self.node(forward::pick(file, local.into_iter(), want)?);
        };
        let spec = import["name"].as_str()?;
        let binding = Imported::new(original, mode);
        // As in the compiler, a declared module comes before a file for it.
        if self.ambient.contains_key(spec) {
            let Imported::Named(original) = binding else {
                return None;
            };
            return self.node(self.ambient(spec, original)?);
        }
        let module = self.module(file, spec)?;
        match binding {
            Imported::Named(original) => self.exported(module, original, want),
            Imported::Default => self.exported(module, "default", want),
            Imported::Namespace => Some(Val::Module(module)),
        }
    }

    /// File and first line of the only `declare module` block for a package.
    pub fn block(&self, spec: &str) -> Option<(&'a Value, u64)> {
        let &(owner, start, _) = self.ambient.get(spec)?.as_ref()?;
        Some((owner, start))
    }

    /// Whether a `declare module` block describes this package.
    pub fn declares_module(&self, spec: &str) -> bool {
        self.ambient.contains_key(spec)
    }

    /// A declaration in the only `declare module` block for a package.
    pub fn ambient(&self, spec: &str, name: &str) -> Option<&'a Value> {
        let &(owner, start, end) = self.ambient.get(spec)?.as_ref()?;
        unique(self.within(owner, name).into_iter().filter(|n| {
            n["startLine"]
                .as_u64()
                .is_some_and(|l| (start..=end).contains(&l))
        }))
    }

    /// Whether a constant can have a written type, which decides its members
    /// instead of the initializer.
    fn annotated(&self, file: &'a Value, node: &Value) -> bool {
        node["startLine"]
            .as_u64()
            .is_some_and(|line| self.files.outline(file).refers(line))
    }

    fn exported(&self, module: &'a Value, name: &'a str, want: Want) -> Option<Val<'a>> {
        let language = self.lang(module)?;
        let Some((_, node)) = forward::find(self.files, module, name, language, want) else {
            let (file, name) = forward::space(self.files, module, name, language)?;
            if file["spaces"][name].is_null() {
                // A module under a name, by an import or by the export itself.
                let import = self.files.outline(file).bound(file, name).next();
                let spec = import.map_or(&file["starSpaces"][name], |(import, ..)| &import["name"]);
                return self.module(file, spec.as_str()?).map(Val::Module);
            }
            return Some(Val::Space(file, name.to_owned()));
        };
        self.node(node)
    }

    fn eval(&mut self, file: &'a Value, shape: &Value, depth: usize) -> Option<Val<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let next = depth + 1;
        let place = |this: &Self, class: bool| {
            let name = shape[1].as_str()?;
            let own = this.files.outline(file).file(file)?["filePath"].as_str()?;
            let found = this.names.within(name, own).iter().copied().filter(|n| {
                n["startLine"] == shape[2]
                    && (n["kind"] == "class") == class
                    && this.owner(n).is_some_and(|f| std::ptr::eq(f, file))
                    && !matches!(n["kind"].as_str(), Some("method" | "property"))
            });
            Some((file, unique(found)?))
        };
        match shape[0].as_str()? {
            "t" => self.written(file, shape[1].as_str()?, next),
            "v" => {
                let name = shape[1].as_str()?;
                let found = self.named(file, name)?;
                // A type-only import has no value to call or construct.
                let mut bound = self.files.outline(file).bound(file, name);
                let erased = bound.any(|(.., mode)| mode.type_only());
                (!erased).then_some(found)
            }
            "y" => self.typed(file, shape[1].as_str()?),
            // A type can be read through a type-only import.
            "q" => {
                let name = shape[2].as_str()?;
                match self.named(file, shape[1].as_str()?)? {
                    Val::Module(module) => {
                        let language = self.lang(module)?;
                        let found = forward::find(self.files, module, name, language, Want::Type)?;
                        self.node(found.1)
                    }
                    module => self.member(module, name, next),
                }
            }
            "f" => Some(Val::Item(place(self, false)?)),
            "i" => Some(Val::Instance(place(self, true)?)),
            "c" => Some(Val::Class(place(self, true)?)),
            "s" => match self.eval(file, &shape[1], next)? {
                Val::Instance(class) => Some(Val::Instance(self.parent(class)?)),
                Val::Class(class) => Some(Val::Class(self.parent(class)?)),
                _ => None,
            },
            "m" => {
                let object = self.eval(file, &shape[1], next)?;
                self.member(object, shape[2].as_str()?, next)
            }
            "()" => {
                let function = self.eval(file, &shape[1], next)?;
                self.call(function, next)
            }
            "n" => match self.eval(file, &shape[1], next)? {
                Val::Class(class) => Some(Val::Instance(class)),
                Val::Text(file, text) => {
                    let text = text.strip_prefix("new ")?.trim().to_owned();
                    self.call(Val::Text(file, text), next)
                }
                _ => None,
            },
            "w" => {
                let value = self.eval(file, &shape[1], next)?;
                self.awaited(value, next)
            }
            "p" => {
                let value = self.eval(file, &shape[1], next)?;
                let value = self.awaited(value, next)?;
                Some(Val::Builtin("Promise", vec![Some(value)]))
            }
            "e" => {
                let value = self.eval(file, &shape[1], next)?;
                match self.settle(value, next)? {
                    Val::Builtin("Array" | "Set", args) => args.into_iter().next()?,
                    _ => None,
                }
            }
            "im" => {
                let module = self.module(file, shape[1].as_str()?)?;
                Some(Val::Builtin("Promise", vec![Some(Val::Module(module))]))
            }
            "o" => Some(Val::Object(file, shape[1].clone())),
            "|" => {
                let mut found = Val::Null;
                for item in shape.as_array()?.iter().skip(1) {
                    let value = self.eval(file, item, next)?;
                    let value = self.settle(value, next)?;
                    if matches!(found, Val::Null) {
                        found = value;
                    } else if !matches!(value, Val::Null) && !same(&found, &value) {
                        return None;
                    }
                }
                Some(found)
            }
            _ => None,
        }
    }

    fn parent(&mut self, (file, class): Place<'a>) -> Option<Place<'a>> {
        let name = unique(
            self.files
                .outline(file)
                .parents(file, class["qualifiedName"].as_str()?),
        )?;
        let (owner, name) = factories::class(self.files, file, name, self.lang(file)?)?;
        let node = unique(
            self.within(owner, name)
                .into_iter()
                .filter(|n| n["kind"] == "class"),
        )?;
        Some((owner, node))
    }

    /// The type of a property or constant. Other values are their own type.
    fn settle(&mut self, value: Val<'a>, depth: usize) -> Option<Val<'a>> {
        let (file, node) = match value {
            Val::Item(place) => place,
            // Only accessors are read without a call.
            Val::Bound(..) => return self.call(value, depth + 1),
            _ => return Some(value),
        };
        if depth > MAX_DEPTH {
            return None;
        }
        let signature = node["signature"].as_str();
        match node["kind"].as_str()? {
            // "T name" for a declared type.
            "property" => {
                let ty = signature?.strip_suffix(node["name"].as_str()?)?.trim();
                self.written(file, ty, depth + 1)
            }
            "method" => self.returned(file, node, depth + 1),
            "constant" | "variable" => {
                if self.annotated(file, node) {
                    return None;
                }
                let class = signature?.strip_prefix("= new ")?.split('(').next()?.trim();
                match self.named(file, class)? {
                    Val::Class(class) => Some(Val::Instance(class)),
                    _ => None,
                }
            }
            _ => Some(Val::Item((file, node))),
        }
    }

    fn member(&mut self, object: Val<'a>, name: &str, depth: usize) -> Option<Val<'a>> {
        let space = match &object {
            Val::Space(file, space) => Some((*file, space.as_str())),
            Val::Item((file, node)) | Val::Class((file, node)) => {
                Some((*file, node["name"].as_str()?))
            }
            _ => None,
        };
        if let Some((file, lines)) = space.and_then(|(f, n)| Some((f, f["spaces"][n].as_array()?)))
        {
            let inside = self.within(file, name).into_iter().filter(|n| {
                lines.iter().any(|span| {
                    n["startLine"].as_u64() >= span[0].as_u64()
                        && n["endLine"].as_u64() <= span[1].as_u64()
                })
            });
            if let Some(node) = unique(inside) {
                return self.node(node);
            }
        }
        if let Val::Item((file, node)) = object {
            if matches!(name, "call" | "apply" | "bind") {
                return None;
            }
            if matches!(node["kind"].as_str(), Some("constant" | "variable")) {
                if self.annotated(file, node) {
                    return None;
                }
                // Functions of an object literal are nodes inside its lines.
                let (start, end) = (node["startLine"].as_u64()?, node["endLine"].as_u64()?);
                let inside = self.within(file, name).into_iter().filter(|n| {
                    n["kind"] == "function"
                        && n["startLine"].as_u64().is_some_and(|l| l > start)
                        && n["endLine"].as_u64().is_some_and(|l| l < end)
                });
                if node["signature"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("= {"))
                {
                    return Some(Val::Item((file, unique(inside)?)));
                }
            }
        }
        if matches!(object, Val::Bound(..)) && matches!(name, "call" | "apply" | "bind") {
            return None;
        }
        match self.settle(object, depth)? {
            Val::Instance(own) if own.1["kind"] != "class" => self.contract(own, name, depth + 1),
            Val::Instance(class) => match self.inherited(class, name, false)? {
                Val::Item(place) if place.1["kind"] == "method" => Some(Val::Bound(place, class)),
                other => Some(other),
            },
            Val::Class(class) => self.inherited(class, name, true),
            Val::Module(module) => {
                let language = self.lang(module)?;
                let found = forward::lookup(self.files, module, name, language);
                self.node(found?.1)
            }
            Val::Object(file, items) => {
                let item = items.get(name)?;
                self.eval(file, item, depth + 1)
            }
            Val::Text(file, text) => {
                let body = text.strip_prefix('{')?.strip_suffix('}')?;
                let mut found = None;
                for item in split(body, &[';', ',', '\n']) {
                    let item = item.trim().trim_start_matches("readonly ");
                    let end = item
                        .find(|c: char| c != '_' && c != '$' && !c.is_alphanumeric())
                        .unwrap_or(item.len());
                    if &item[..end] != name {
                        continue;
                    }
                    let rest = item[end..].trim_start_matches('?').trim();
                    let ty = if rest.starts_with('(') {
                        let result = after_brackets(rest)?;
                        let arguments = &rest[..rest.len() - result.len()];
                        format!("{arguments} => {}", result.trim().strip_prefix(':')?)
                    } else {
                        rest.strip_prefix(':')?.to_owned()
                    };
                    if found.replace(ty).is_some() {
                        return None;
                    }
                }
                self.written(file, &found?, depth + 1)
            }
            Val::Builtin("Array", _) if name == "length" => None,
            value @ Val::Builtin(..) => Some(Val::Method(Box::new(value), name.to_owned())),
            _ => None,
        }
    }

    /// Member of an interface or of an alias for an object type. Overloads stay open.
    fn contract(&mut self, own: Place<'a>, name: &str, depth: usize) -> Option<Val<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (file, node) = own;
        let qualified = node["qualifiedName"].as_str()?;
        let found = self.within(file, &format!("{qualified}::{name}"));
        let mut methods = found
            .into_iter()
            .filter(|n| n["kind"] == "method")
            .peekable();
        if methods.peek().is_some() {
            return Some(Val::Bound((file, unique(methods)?), own));
        }
        // Without a text, a property could hide an inherited member.
        let text = file["types"].get(node["name"].as_str()?);
        if let Some(text) = text {
            let text = Val::Text(file, text.as_str()?.to_owned());
            if let Some(found) = self.member(text, name, depth + 1) {
                return Some(found);
            }
        }
        let mut inherited = None;
        let parents: Vec<_> = self.files.outline(file).parents(file, qualified).collect();
        for parent in parents {
            let found = match self.typed(file, parent)? {
                Val::Class(class) => self.member(Val::Instance(class), name, depth + 1),
                Val::Item(place) if place.1["kind"] == "interface" => {
                    self.contract(place, name, depth + 1)
                }
                _ => return None,
            };
            match (&inherited, found) {
                (Some(known), Some(found)) if !same(known, &found) => return None,
                (None, Some(found)) => inherited = Some(found),
                _ => {}
            }
        }
        inherited
    }

    fn inherited(&mut self, class: Place<'a>, name: &str, fixed: bool) -> Option<Val<'a>> {
        let mut at = class;
        for _ in 0..16 {
            let qualified = format!("{}::{name}", at.1["qualifiedName"].as_str()?);
            // A property and a method cannot share one name on one side.
            let mut own = self
                .within(at.0, &qualified)
                .into_iter()
                .filter(|n| matches!(n["kind"].as_str(), Some("method" | "property")))
                .peekable();
            if own.peek().is_some() {
                let node = unique(own)?;
                // Only TypeScript nodes record a static modifier.
                let open = node["kind"] == "property"
                    || matches!(node["language"].as_str(), Some("javascript" | "jsx"));
                return (open || (node["isStatic"] == true) == fixed)
                    .then_some(Val::Item((at.0, node)));
            }
            at = self.parent(at)?;
        }
        None
    }

    fn returned(&mut self, file: &'a Value, node: &'a Value, depth: usize) -> Option<Val<'a>> {
        let mut signature = node["signature"].as_str()?.trim();
        if !signature.starts_with('(') {
            // A member of an alias has its name in front: `run?(): A`, `run: () => A`.
            let rest = signature.strip_prefix(node["name"].as_str()?)?;
            signature = rest.trim_start_matches(['?', ':', ' ']);
            if !signature.starts_with('(') {
                return None;
            }
        }
        let rest = after_brackets(signature)?.trim();
        let ty = rest.strip_prefix(':').or(rest.strip_prefix("=>"))?;
        self.written(file, ty, depth)
    }

    fn call(&mut self, function: Val<'a>, depth: usize) -> Option<Val<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        match function {
            Val::Bound((file, node), class) => {
                let own = node["signature"]
                    .as_str()
                    .filter(|s| s.starts_with('('))
                    .and_then(after_brackets)
                    .is_some_and(|ty| ty.trim().trim_start_matches(':').trim() == "this");
                if own {
                    return Some(Val::Instance(class));
                }
                self.returned(file, node, depth + 1)
            }
            Val::Item((file, node))
                if matches!(node["kind"].as_str(), Some("function" | "method")) =>
            {
                self.returned(file, node, depth + 1)
            }
            item @ Val::Item(_) => match self.settle(item, depth + 1)? {
                Val::Item(_) => None,
                value => self.call(value, depth + 1),
            },
            Val::Text(file, text) => {
                let result = after_brackets(text.strip_prefix('(').map(|_| text.as_str())?)?
                    .trim()
                    .strip_prefix("=>")?
                    .to_owned();
                self.written(file, &result, depth + 1)
            }
            Val::Method(object, name) => {
                let Val::Builtin(kind, args) = *object else {
                    return None;
                };
                let first = || args.first().cloned().flatten();
                match (kind, name.as_str()) {
                    ("Array", "find" | "at" | "pop" | "shift" | "findLast") => first(),
                    ("Array", "filter" | "slice" | "reverse" | "sort" | "concat" | "values")
                    | ("Set", "values" | "keys")
                    | ("Map", "keys") => Some(Val::Builtin("Array", vec![first()])),
                    ("Map", "get") => args.get(1).cloned().flatten(),
                    ("Map", "values") => {
                        Some(Val::Builtin("Array", vec![args.get(1).cloned().flatten()]))
                    }
                    ("Promise", "catch" | "finally") => Some(Val::Builtin("Promise", args)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn awaited(&mut self, value: Val<'a>, depth: usize) -> Option<Val<'a>> {
        match self.settle(value, depth)? {
            Val::Builtin("Promise", args) => args.into_iter().next()?,
            other => Some(other),
        }
    }

    /// A type as the source writes it, read in the file that declares it.
    fn written(&mut self, file: &'a Value, text: &str, depth: usize) -> Option<Val<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let next = depth + 1;
        let mut text = text.trim().trim_start_matches('|').trim();
        text = text.strip_prefix("readonly ").unwrap_or(text).trim();
        if text.starts_with('(') {
            let rest = after_brackets(text)?.trim();
            if rest.starts_with("=>") {
                return Some(Val::Text(file, text.to_owned()));
            }
            if rest.is_empty() {
                return self.written(file, &text[1..text.len() - 1], next);
            }
        }
        if let Some(function) = text.strip_prefix("new ") {
            return after_brackets(function.trim())?
                .trim()
                .starts_with("=>")
                .then(|| Val::Text(file, text.to_owned()));
        }
        let alternatives = split(text, &['|']);
        if alternatives.len() > 1 {
            let mut found = Val::Null;
            for item in &alternatives {
                let value = self.written(file, item, next)?;
                if matches!(found, Val::Null) {
                    found = value;
                } else if !matches!(value, Val::Null) && !same(&found, &value) {
                    return None;
                }
            }
            return Some(found);
        }
        if matches!(text, "null" | "undefined") {
            return Some(Val::Null);
        }
        if split(text, &['&', '?']).len() > 1 {
            return None;
        }
        if let Some(item) = text.strip_suffix("[]") {
            return Some(Val::Builtin("Array", vec![self.written(file, item, next)]));
        }
        if text.starts_with('{') {
            return after_brackets(text)?
                .trim()
                .is_empty()
                .then(|| Val::Text(file, text.to_owned()));
        }
        if let Some(query) = text.strip_prefix("typeof ") {
            return self.query(file, query.trim());
        }
        if text.starts_with("import(") {
            return match self.query(file, text)? {
                Val::Class(class) => Some(Val::Instance(class)),
                _ => None,
            };
        }
        if let Some((name, args)) = text.split_once('<') {
            let name = name.trim();
            let args = split(args.strip_suffix('>')?, &[',']);
            if self.declares(file, name) {
                return self.instance(file, name, next);
            }
            let mut args = args.iter().map(|a| self.written(file, a, next));
            return match name {
                "Promise" => Some(Val::Builtin("Promise", args.collect())),
                "Array" | "ReadonlyArray" | "Iterable" | "IterableIterator" => {
                    Some(Val::Builtin("Array", args.collect()))
                }
                "Set" | "ReadonlySet" => Some(Val::Builtin("Set", args.collect())),
                "Map" | "ReadonlyMap" => Some(Val::Builtin("Map", args.collect())),
                "NonNullable" | "Readonly" | "Required" => args.next()?,
                "Awaited" => {
                    let value = args.next()??;
                    drop(args);
                    self.awaited(value, next)
                }
                "ReturnType" => {
                    let value = args.next()??;
                    drop(args);
                    self.call(value, next)
                }
                "InstanceType" => match args.next()?? {
                    Val::Class(class) => Some(Val::Instance(class)),
                    _ => None,
                },
                _ => None,
            };
        }
        self.instance(file, text, next)
    }

    fn declares(&self, file: &'a Value, name: &str) -> bool {
        !self.within(file, name).is_empty()
            || self.files.outline(file).bound(file, name).next().is_some()
    }

    fn instance(&mut self, file: &'a Value, text: &str, depth: usize) -> Option<Val<'a>> {
        let found = match text.split_once('.') {
            Some((module, name)) if identifier(name) => match self.named(file, module)? {
                Val::Module(module) => {
                    let (_, node) = forward::lookup(self.files, module, name, self.lang(module)?)?;
                    self.node(node)?
                }
                _ => return None,
            },
            _ if identifier(text) => self.named(file, text)?,
            _ => return None,
        };
        match found {
            Val::Class(class) => Some(Val::Instance(class)),
            Val::Item((file, node))
                if matches!(node["kind"].as_str(), Some("interface" | "type_alias")) =>
            {
                if node["kind"] == "interface" {
                    return Some(Val::Instance((file, node)));
                }
                let text = file["types"][node["name"].as_str()?].as_str()?;
                if text.starts_with('{') && after_brackets(text) == Some("") {
                    return Some(Val::Instance((file, node)));
                }
                self.written(file, text, depth)
            }
            _ => None,
        }
    }

    /// typeof a.b or typeof import('./module').a
    fn query(&mut self, file: &'a Value, text: &str) -> Option<Val<'a>> {
        let (mut value, path) = if let Some(rest) = text.strip_prefix("import(") {
            let (spec, path) = rest.split_once(')')?;
            (Val::Module(self.module(file, quoted(spec.trim())?)?), path)
        } else {
            let end = text.find('.').unwrap_or(text.len());
            (self.named(file, &text[..end])?, &text[end..])
        };
        for name in path.split('.').skip(1) {
            value = self.member(value, name.trim(), MAX_DEPTH - 4)?;
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::Files;
    use super::*;

    fn project(files: &[(&str, &str)]) -> Files {
        files
            .iter()
            .map(|(path, source)| {
                let language = if path.ends_with("js") {
                    "javascript"
                } else {
                    "typescript"
                };
                let mut data = crate::local::Extractor::Native
                    .extract_for_resolution(path, language, source)
                    .unwrap();
                forward::annotate_exports(&mut data, source);
                super::super::super::annotate_receivers(&mut data, source);
                ((*path).to_owned(), data)
            })
            .collect()
    }

    /// File, qualified name and line of the targets of sites spelled `name`.
    fn targets(files: &[(&str, &str)], name: &str) -> Vec<String> {
        let files = project(files);
        super::super::super::resolve(&files)
            .edges
            .iter()
            .filter(|e| e["metadata"]["refName"] == name && e["kind"] != "imports")
            .map(|e| {
                let node = files
                    .values()
                    .flat_map(nodes)
                    .find(|n| n["id"] == e["target"])
                    .unwrap();
                format!(
                    "{}:{}:{}",
                    node["filePath"].as_str().unwrap(),
                    node["qualifiedName"].as_str().unwrap(),
                    node["startLine"]
                )
            })
            .collect()
    }

    const GRAPH: &str = "import { Base } from './base';
export class Graph extends Base {
  static async init(): Promise<Graph> { return new Graph(); }
  static open(): Graph { return new Graph(); }
  close(): void {}
  chain(): this { return this; }
}
export default Graph;";
    const BASE: &str = "export class Base { sync(): void {} }";
    const OTHER: &str =
        "export class Cache { get() {} close() {} sync() {} } export class Pool { close() {} }";

    fn call(main: &str, name: &str) -> Vec<String> {
        targets(
            &[
                ("t/main.ts", main),
                ("src/index.ts", GRAPH),
                ("src/base.ts", BASE),
                ("src/other.ts", OTHER),
                (
                    "src/barrel.ts",
                    "import Graph from '.';\nexport { Graph as Renamed };\nexport * from './other';",
                ),
            ],
            name,
        )
    }

    use super::super::super::nodes;
    #[test]
    fn default_barrel_and_dynamic_imports_reach_one_class() {
        let hit = ["src/index.ts:Graph::close:5"];
        for main in [
            "import G from '../src/index';\nlet g: G;\nbeforeEach(async () => { g = await G.init(); });\nit('x', () => { g.close(); });",
            "import G, { type Graph } from '../src/index';\nfunction f() { const g = G.open(); g.close(); }",
            "import * as ns from '../src';\nfunction f() { const g = ns.Graph.open(); g.close(); }",
            "import { Renamed } from '../src/barrel';\nfunction f() { const g = new Renamed(); g.close(); }",
            "async function f() { const { Graph } = await import('../src/index.js'); const g = await Graph.init(); g.close(); }",
            "async function f() { const { default: D } = await import('../src/index'); const g = await D.init(); g.close(); }",
            "import {\n  // the graph, not a cache\n  Graph,\n} from '../src/index';\nfunction f(g: Graph | undefined) { g?.close(); }",
            "import { Graph } from '../src/index';\nfunction make() { const g = Graph.open(); return { g, n: 1 }; }\nfunction f() { const { g } = make(); g.close(); }",
            "import { Graph } from '../src/index';\ninterface Deps { open(n: string): Promise<Graph>; }\nasync function f(d: Deps) { const g = await d.open('a'); g.close(); }",
            "import { Graph } from '../src/index';\nconst all = new Map<string, Graph>();\nfunction f() { for (const g of all.values()) g.close(); }",
            "import { Graph } from '../src/index';\nfunction f(list: Graph[]) { list.forEach((g) => g.close()); }",
        ] {
            assert_eq!(call(main, "g.close"), hit, "{main}");
        }
        assert_eq!(
            call(
                "import G from '../src/index';\nfunction f() { G.open().chain().sync(); }",
                "sync"
            ),
            ["src/base.ts:Base::sync:1"]
        );
    }

    #[test]
    fn uncertain_receivers_stay_unresolved() {
        for main in [
            "function f(x: any) { x.list.close(); }",
            "function f() { process.stdin.close(); }",
            "import { Graph } from '../src/index';\nfunction f(x: Graph | Pool) { x!.close(); }",
            "import { Graph } from '../src/index';\nfunction f<Graph>(x: Graph) { x!.close(); }",
            "import { Graph } from './missing';\nfunction f(x: Graph) { x!.close(); }",
            "import { Graph } from '../src/index';\nfunction f(c: boolean) { let x = Graph.open(); if (c) x = other(); x!.close(); }",
            "import { Graph } from '../src/index';\nfunction f() { Graph.init().close(); }",
            "import { Graph } from '../src/index';\nfunction f(x: Partial<Graph>) { x!.close(); }",
            "class Local { run() { this.close(); } }",
        ] {
            assert!(call(main, "close").is_empty(), "{main}");
        }
        // Map.get is not a project method called get.
        let main = "class A { private m = new Map<string, number>(); f() { this.m.get('a'); } }";
        assert!(call(main, "get").is_empty());
    }

    #[test]
    fn bare_names_need_a_binding_or_a_global_script() {
        let lib = (
            "lib.ts",
            "export function write() {}\nexport interface Response {}",
        );
        for main in [
            "import { it } from 'vitest';\nit('a', () => { const write = (s: string) => s; write('a'); });",
            "import { it } from 'vitest';\nit('a', () => { write('a'); });",
            "import { it } from 'vitest';\nfunction f(write: any) { write(); }",
        ] {
            assert!(targets(&[("main.ts", main), lib], "write").is_empty(), "{main}");
        }
        let main =
            "import { it } from 'vitest';\nfunction f(): Response { return new Response(); }";
        assert!(targets(&[("main.ts", main), lib], "Response").is_empty());
        let main = "function a() {\n  function run() {}\n  run();\n}\nfunction b() {\n  function run() {}\n  run();\n}";
        assert_eq!(
            targets(&[("main.ts", main)], "run"),
            ["main.ts:a::run:2", "main.ts:b::run:6"]
        );
        let main = "import { write } from './lib';\nfunction f() { write(); }";
        assert_eq!(
            targets(&[("main.ts", main), lib], "write"),
            ["lib.ts:write:1"]
        );
    }

    #[test]
    fn object_members_need_an_unannotated_constant() {
        let tool = "export const tool = {\n  name: 'a',\n  run(x: string): number { return 1; },\n};\nfunction run() {}";
        let main = "import { tool } from './tool';\nfunction f() { tool.run('a'); }";
        let call = |tool: &str| targets(&[("main.ts", main), ("tool.ts", tool)], "tool.run");
        assert_eq!(call(tool), ["tool.ts:run:3"]);
        // The written type decides the member, not this implementation.
        let typed = tool.replace("tool =", "tool: Tool =");
        assert!(call(&typed).is_empty());
    }

    #[test]
    fn qualified_types_never_use_an_equal_global_name() {
        let script = ("script.ts", "interface Message { text: string }");
        let lib = ("lib.ts", "export interface Message { id: number }");
        let main = "import type * as ns from './lib';\nfunction f(m: ns.Message) {}";
        assert_eq!(
            targets(&[("main.ts", main), lib, script], "Message"),
            ["lib.ts:Message:1"]
        );
        let gone = main.replace("./lib", "package");
        assert!(targets(&[("main.ts", &gone), lib, script], "Message").is_empty());
    }

    #[test]
    fn commonjs_modules_bind_through_require() {
        let main = "const { tool, gone } = require('./common.cjs');\nconst lib = require('./common.cjs');\nfunction f() { tool(); lib.tool(); gone(); }";
        let files = |common| {
            [
                ("main.js", main),
                ("common.cjs", common),
                ("b.js", "function gone() {}"),
            ]
        };
        let both = files("function inner() {}\nmodule.exports = { tool: inner };");
        assert_eq!(targets(&both, "tool"), ["common.cjs:inner:1"]);
        assert_eq!(targets(&both, "lib.tool"), ["common.cjs:inner:1"]);
        assert!(targets(&both, "gone").is_empty());
        let main = main.replace(".cjs'", "'");
        let typed = [("main.ts", main.as_str()), both[1]];
        assert_eq!(targets(&typed, "tool"), ["common.cjs:inner:1"]);
        let dynamic = files("function tool() {}\nmodule.exports = make({ tool });");
        assert!(targets(&dynamic, "tool").is_empty());
    }

    #[test]
    fn namespaces_select_their_own_functions() {
        let lib = "export interface A { x: number }\nexport namespace A {\n  export function make(): A { return { x: 1 }; }\n}\nexport interface B { y: number }\nexport namespace B {\n  export function make(): B { return { y: 1 }; }\n}";
        let main = "import { A, B } from './lib';\nfunction f() { B.make(); A.make(); A.gone(); }";
        let files = [("main.ts", main), ("lib.ts", lib)];
        assert_eq!(targets(&files, "B.make"), ["lib.ts:make:7"]);
        assert_eq!(targets(&files, "A.make"), ["lib.ts:make:3"]);
        assert!(targets(&files, "A.gone").is_empty());
    }

    #[test]
    fn type_text_splits_only_at_the_top_level() {
        assert_eq!(split("A<B | C> | D", &['|']), ["A<B | C> ", " D"]);
        assert_eq!(split("(a: A | B) => C", &['|']).len(), 1);
        assert_eq!(split("'|' | \"a|b\"", &['|']).len(), 2);
        assert_eq!(after_brackets("(a: () => void): B"), Some(": B"));
        assert_eq!(after_brackets("(a"), None);
    }
}
