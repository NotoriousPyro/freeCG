// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types of expressions, and which overload a call means.
//!
//! What cannot be told is unknown. An overload is chosen only if no other one can
//! apply to the arguments, or if it is more specific than all others that can.

use super::facts::{Member, Op, Parameter};
use super::index::{replace, Binding, Den, Found, Id, Index, Ty};
use std::rc::Rc;

/// Whether an argument can be passed to a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    No,
    Maybe,
    Yes,
}

/// How arguments are matched, in the order of the Java specification.
const PHASES: [(bool, bool); 3] = [(false, false), (true, false), (true, true)];

const NUMBERS: [&str; 6] = ["byte", "short", "int", "long", "float", "double"];

/// Whether a path looks like packages and a type: `org.lib.Type`.
fn lower(path: &str) -> bool {
    let parts: Vec<_> = path.split('.').collect();
    let (_, packages) = parts.split_last().unwrap_or((&"", &[]));
    packages.len() > 1 && packages.iter().all(|p| p.starts_with(char::is_lowercase))
}

fn primitive(name: &str) -> Ty {
    Ty::Primitive(name.to_owned())
}

fn wrapper(name: &str) -> Option<&'static str> {
    Some(match name {
        "int" => "java.lang.Integer",
        "long" => "java.lang.Long",
        "short" => "java.lang.Short",
        "byte" => "java.lang.Byte",
        "char" => "java.lang.Character",
        "float" => "java.lang.Float",
        "double" => "java.lang.Double",
        "boolean" => "java.lang.Boolean",
        _ => return None,
    })
}

/// Whether the type has an unknown part.
fn partial(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown | Ty::Open(..) => true,
        Ty::Own(_, all) | Ty::All(all) => all.iter().any(partial),
        Ty::Array(element) => partial(element),
        Ty::Function(receiver, parameters, result) => {
            receiver.as_ref().is_some_and(|r| partial(r))
                || parameters.iter().any(partial)
                || partial(result)
        }
        _ => false,
    }
}

/// Type parameters that a call leaves open are unknown outside of it.
fn close(ty: &Ty) -> Ty {
    match ty {
        Ty::Open(..) => Ty::Unknown,
        Ty::Own(id, all) => Ty::Own(*id, all.iter().map(close).collect()),
        Ty::All(all) => Ty::All(all.iter().map(close).collect()),
        Ty::Array(element) => Ty::Array(Box::new(close(element))),
        Ty::Function(receiver, parameters, result) => Ty::Function(
            receiver.as_ref().map(|r| Box::new(close(r))),
            parameters.iter().map(close).collect(),
            Box::new(close(result)),
        ),
        _ => ty.clone(),
    }
}

fn bind(binding: &mut Binding, open: &Ty, value: Ty) {
    match binding.iter_mut().find(|(p, _)| p == open) {
        Some(entry) => entry.1 = value,
        None => binding.push((open.clone(), value)),
    }
}

/// The parts of a call row.
pub(super) struct Call<'i> {
    pub id: Id,
    pub scope: Id,
    pub name: &'i str,
    pub receiver: usize,
    expected: usize,
    types: &'i [usize],
    pub arguments: &'i [usize],
}

impl<'a> Index<'a> {
    pub(super) fn call(&self, id: Id) -> Option<Call<'_>> {
        let row = self.row(id);
        let at = &row.at;
        let (receiver, expected, types, arguments) = match row.op {
            Op::Call => {
                let end = 4 + at[3];
                (at[1], at[2], &at[4..end], &at[end..])
            }
            Op::New => (at[1], at[2], &[][..], &at[3..]),
            Op::Apply => (at[1], 0, &[][..], &at[2..]),
            _ => return None,
        };
        Some(Call {
            id,
            scope: (id.0, at[0]),
            name: &row.name,
            receiver,
            expected,
            types,
            arguments,
        })
    }

    pub(super) fn library(&self, name: &str, arguments: Vec<Ty>) -> Ty {
        match self.path(0, name) {
            Den::Type(Ty::Own(id, _)) => Ty::Own(id, arguments),
            _ => Ty::External(name.to_owned()),
        }
    }

    pub(super) fn boxed(&self, ty: Ty) -> Ty {
        match &ty {
            Ty::Primitive(name) => wrapper(name).map_or(ty.clone(), |n| self.library(n, vec![])),
            _ => ty,
        }
    }

    fn unboxed(&self, ty: &Ty) -> Option<String> {
        match ty {
            Ty::Primitive(name) => Some(name.clone()),
            Ty::Own(..) => ["boolean", "char"]
                .iter()
                .chain(&NUMBERS)
                .find(|n| wrapper(n).is_some_and(|w| self.is(ty, w)))
                .map(|n| (*n).to_owned()),
            _ => None,
        }
    }

    // Types of rows

    pub(super) fn ty(&self, id: Id) -> Ty {
        if id.1 == 0 {
            return Ty::Unknown;
        }
        self.once(&self.types, (0, id), Ty::Unknown, || self.evaluate(id))
    }

    fn evaluate(&self, id: Id) -> Ty {
        let row = self.row(id);
        let at = |n: usize| (id.0, row.at.get(n).copied().unwrap_or_default());
        let rest = |from: usize| -> Vec<Ty> {
            let rows = row.at.iter().skip(from);
            rows.map(|&r| self.ty((id.0, r))).collect()
        };
        match row.op {
            Op::Unknown | Op::Import | Op::Object => Ty::Unknown,
            Op::Type => self.declared(id),
            Op::Primitive if row.name == "null" => Ty::Null,
            Op::Primitive => primitive(&row.name),
            Op::Array => Ty::Array(Box::new(self.ty(at(0)))),
            Op::Function => {
                let receiver = (at(0).1 != 0).then(|| Box::new(self.ty(at(0))));
                Ty::Function(receiver, rest(2), Box::new(self.ty(at(1))))
            }
            Op::All => Ty::All(rest(0)),
            Op::Name | Op::Captured | Op::Field => match self.den(id) {
                Den::Value(ty) => ty,
                Den::Type(ty) => self.instance(&ty),
                _ => Ty::Unknown,
            },
            Op::Call | Op::New | Op::Apply => self.outcome(id),
            Op::This if row.name.is_empty() => self.this(at(0)),
            Op::This => self.outer_this(at(0), &row.name),
            Op::Super => self.superior(at(0), &row.name),
            Op::Element => self.element(&self.ty(at(0))),
            Op::Component => self.component(&self.ty(at(0)), &row.name),
            Op::Lambda => {
                let count = at(2).1;
                let parameters = rest(3).into_iter().take(count).collect();
                let result = match row.name.as_str() {
                    "block" => primitive("void"),
                    _ => self.ty(at(0)),
                };
                Ty::Function(None, parameters, Box::new(result))
            }
            Op::Parameter => {
                let place = row.name.parse::<usize>().unwrap_or_default();
                match self.function(&self.ty(at(0))) {
                    Some(Ty::Function(_, parameters, _)) => {
                        parameters.get(place).cloned().unwrap_or(Ty::Unknown)
                    }
                    _ => Ty::Unknown,
                }
            }
            // Null where a lambda has no receiver, or none that is known.
            Op::Receiver => match self.function(&self.ty(at(0))) {
                Some(Ty::Function(Some(receiver), ..)) => *receiver,
                _ => Ty::Null,
            },
            Op::Slot => self.slot(at(0), row.name.parse().unwrap_or_default()),
            Op::Method => self.reference(id),
            Op::Either => self.join(rest(0)),
            Op::Operator => {
                let sides = rest(0);
                match self.operator(&row.name, &sides) {
                    Ty::Unknown if self.language(id.0) != "java" => {
                        self.overloaded(id, &row.name, &sides)
                    }
                    found => found,
                }
            }
            Op::Class if row.name == "type" => Ty::Unknown,
            Op::Class => {
                let kotlin = self.language(id.0) == "kotlin";
                let name = if kotlin {
                    "kotlin.reflect.KClass"
                } else {
                    "java.lang.Class"
                };
                self.library(name, vec![self.boxed(self.ty(at(0)))])
            }
            Op::Argument | Op::Present => self.ty(at(0)),
            Op::Narrow => self.narrowed(&self.ty(at(0)), self.ty(at(1))),
            Op::Member if row.name.is_empty() => {
                let own = self.around(at(1)).map(|t| self.itself(t));
                Ty::All(own.into_iter().chain([self.ty(at(0))]).collect())
            }
            Op::Member => {
                let found = self.held(&self.ty(at(0)), &row.name);
                found.map_or(Ty::Unknown, |id| self.denoted(id))
            }
            Op::Spread => self.ty(at(0)),
        }
    }

    /// The second type with the type arguments that the first one gives to it.
    fn narrowed(&self, value: &Ty, ty: Ty) -> Ty {
        let (Ty::Own(id, all), Ty::Own(base, given)) = (&ty, value) else {
            return ty;
        };
        if !all.is_empty() {
            return ty;
        }
        let own = self.itself(*id);
        let (Ty::Own(_, parameters), Some(seen)) = (&own, self.above(&own, *base)) else {
            return ty;
        };
        let known = |p: &Ty| {
            let mut pairs = seen.iter().zip(given);
            pairs
                .find(|(s, _)| *s == p)
                .map_or(Ty::Unknown, |(_, g)| g.clone())
        };
        Ty::Own(*id, parameters.iter().map(known).collect())
    }

    fn declared(&self, id: Id) -> Ty {
        let row = self.row(id);
        let scope = (id.0, row.at[0]);
        let arguments: Vec<_> = row.at[1..].iter().map(|&r| self.ty((id.0, r))).collect();
        let language = self.language(id.0);
        if language != "java" && matches!(row.name.as_str(), "Array" | "kotlin.Array") {
            if let [element] = &arguments[..] {
                return Ty::Array(Box::new(element.clone()));
            }
        }
        if language == "scala" && row.name == "Nothing" {
            return Ty::Null;
        }
        if language == "kotlin" && arguments.is_empty() {
            let element = row
                .name
                .strip_suffix("Array")
                .unwrap_or_default()
                .to_lowercase();
            if wrapper(&element).is_some() {
                return Ty::Array(Box::new(primitive(&element)));
            }
            if row.name == "Char" {
                return self.library("java.lang.Character", vec![]);
            }
            // It fits everywhere, like `null`.
            if row.name == "Nothing" {
                return Ty::Null;
            }
        }
        let mut parts = row.name.split('.');
        let first = parts.next().unwrap_or_default();
        let mut found = self.named(scope, first);
        if language == "scala" && row.name.contains('.') {
            // The first part is an object, a package or a value.
            let mut path = match self.reach(scope, first) {
                Den::Nothing => self.lookup(scope, None, first),
                path => path,
            };
            let mut parts = parts.clone().peekable();
            while let Some(name) = parts.next() {
                path = match (path, parts.peek()) {
                    (Den::Value(ty), None) => {
                        let found = self.held(&ty, name).map(|id| self.denoted(id));
                        found.map_or(Den::Nothing, Den::Type)
                    }
                    (Den::Type(Ty::Own(id, _)), None) => {
                        let own = self.inner(id, name);
                        let own = own.or_else(|| self.inner(self.counterpart(id)?, name));
                        own.map_or(Den::Nothing, Den::Type)
                    }
                    (Den::Package(path), None) => self.path(id.0, &format!("{path}.{name}")),
                    (path, None) => match self.select(path, scope, name) {
                        found @ Den::Type(_) => found,
                        _ => Den::Nothing,
                    },
                    (path, _) => self.select(path, scope, name),
                };
            }
            return match path {
                Den::Type(Ty::Own(own, _)) => Ty::Own(own, arguments),
                Den::Type(found) => found,
                // Without a declaration, it can also be a value.
                _ if self.path(id.0, first) == Den::Nothing && !lower(&row.name) => Ty::Unknown,
                _ => Ty::External(row.name.clone()),
            };
        }
        for name in parts {
            found = match &found {
                Ty::Own(owner, _) => self.inner(*owner, name).unwrap_or(Ty::Unknown),
                Ty::External(path) if path == first => match self.path(id.0, &row.name) {
                    Den::Type(ty) => ty,
                    _ => Ty::External(row.name.clone()),
                },
                Ty::External(path) => Ty::External(format!("{path}.{name}")),
                _ => Ty::Unknown,
            };
            if matches!(&found, Ty::Own(..)) && row.name.contains('.') {
                // A full name was resolved as a whole.
                if let Ty::Own(own, _) = &found {
                    if self.full_name(*own) == row.name {
                        break;
                    }
                }
            }
            if found == Ty::External(row.name.clone()) {
                break;
            }
        }
        match found {
            Ty::Own(own, old) if old.is_empty() => Ty::Own(own, arguments),
            Ty::Param(..) => found,
            // An alias has its own type parameters.
            _ => replace(&found, &self.aliased(&found, &arguments)),
        }
    }

    fn aliased(&self, ty: &Ty, arguments: &[Ty]) -> Binding {
        let parts: Vec<&Ty> = match ty {
            Ty::Param(scope, _) if self.aliases.contains(scope) => {
                let generics = self.scope(*scope).generics.iter().enumerate();
                let value = |at: usize| arguments.get(at).cloned().unwrap_or(Ty::Unknown);
                return generics
                    .map(|(at, (name, _))| (Ty::Param(*scope, name.clone()), value(at)))
                    .collect();
            }
            Ty::Own(_, all) | Ty::All(all) => all.iter().collect(),
            Ty::Array(element) => vec![element],
            Ty::Function(receiver, parameters, result) => {
                let parts = receiver.iter().map(|r| &**r).chain(parameters);
                parts.chain([&**result]).collect()
            }
            _ => vec![],
        };
        let mut found = parts.into_iter().map(|p| self.aliased(p, arguments));
        found.find(|b| !b.is_empty()).unwrap_or_default()
    }

    /// Receiver that a scope adds.
    fn receiver(&self, file: usize, scope: usize) -> Option<Ty> {
        let row = self.scope((file, scope)).receiver;
        if row == 0 {
            return None;
        }
        Some(self.ty((file, row))).filter(|t| !matches!(t, Ty::Unknown | Ty::Null))
    }

    fn this(&self, scope: Id) -> Ty {
        let (file, mut at) = scope;
        loop {
            let entry = self.scope((file, at));
            if let Some(receiver) = self.receiver(file, at) {
                return receiver;
            }
            if entry.owner != 0 {
                return self.itself((file, entry.owner - 1));
            }
            if at == 0 {
                return Ty::Unknown;
            }
            at = entry.parent;
        }
    }

    fn outer_this(&self, scope: Id, name: &str) -> Ty {
        let name = name.rsplit('.').next().unwrap_or(name);
        let mut class = self.around(scope);
        while let Some(ty) = class {
            // An object in Scala has a `$` behind its name.
            let own = &self.class(ty).name;
            if own == name || own.strip_suffix('$') == Some(name) {
                return self.itself(ty);
            }
            class = self.outer(ty);
        }
        Ty::Unknown
    }

    fn superior(&self, scope: Id, name: &str) -> Ty {
        let mut class = self.around(scope);
        if !name.is_empty() {
            let short = name.rsplit('.').next().unwrap_or(name);
            // `Outer.super` or `Interface.super`.
            let mut outer = class;
            while let Some(ty) = outer {
                if self.class(ty).name == short {
                    class = outer;
                    break;
                }
                outer = self.outer(ty);
            }
            if outer.is_none() {
                return self.named(scope, short);
            }
        }
        let Some(class) = class else {
            return Ty::Unknown;
        };
        let mut bases = Vec::new();
        let mut interface = false;
        for &row in &self.class(class).supers {
            let ty = self.ty((class.0, row));
            if let Ty::Own(id, _) = &ty {
                interface = matches!(self.class(*id).kind.as_str(), "interface" | "trait");
            }
            if !interface || self.language(class.0) != "java" {
                bases.push(ty);
            }
        }
        let root = self.library("java.lang.Object", vec![]);
        match bases.len() {
            0 => root,
            1 => bases.remove(0),
            _ => Ty::All(bases),
        }
    }

    /// Value that the name of a type stands for: an object or a companion.
    pub(super) fn instance(&self, ty: &Ty) -> Ty {
        if let Ty::Own(id, _) = ty {
            if self.class(*id).kind == "object" {
                return ty.clone();
            }
            if let Some(companion) = self.companion(*id) {
                return self.itself(companion);
            }
        }
        Ty::Unknown
    }

    fn element(&self, ty: &Ty) -> Ty {
        if let Ty::Array(element) = ty {
            return (**element).clone();
        }
        let sources = [
            "java.lang.Iterable",
            "java.util.Iterator",
            "kotlin.sequences.Sequence",
            "scala.collection.IterableOnce",
        ];
        for name in sources {
            if let Ty::Own(id, _) = self.library(name, vec![]) {
                if let Some(arguments) = self.above(ty, id) {
                    return arguments.into_iter().next().unwrap_or(Ty::Unknown);
                }
            }
        }
        if let Ty::Own(id, _) = self.library("java.util.Map", vec![]) {
            if let Some(arguments) = self.above(ty, id) {
                return self.library("java.util.Map.Entry", arguments);
            }
        }
        Ty::Unknown
    }

    fn component(&self, ty: &Ty, name: &str) -> Ty {
        let place: usize = name.parse().unwrap_or_default();
        let Ty::Own(id, arguments) = ty else {
            return match ty {
                Ty::Array(element) => (**element).clone(),
                _ => Ty::Unknown,
            };
        };
        // Value of a delegated property.
        if name == "by" {
            return match self.class(*id).name.as_str() {
                "Lazy" => arguments.first().cloned().unwrap_or(Ty::Unknown),
                "ReadWriteProperty" | "ReadOnlyProperty" => {
                    arguments.last().cloned().unwrap_or(Ty::Unknown)
                }
                _ => {
                    let (found, _) = self.members(ty, "getValue", "method");
                    found
                        .first()
                        .map_or(Ty::Unknown, |f| close(&self.opened(f, &self.result(f))))
                }
            };
        }
        if self.language(id.0) == "scala" {
            return self.extracted(*id, arguments, place);
        }
        // Tuples, pairs and map entries have one type argument for each.
        let class = self.class(*id);
        if class.name.starts_with("Tuple") || matches!(class.name.as_str(), "Pair" | "Triple") {
            return arguments.get(place).cloned().unwrap_or(Ty::Unknown);
        }
        if let Ty::Own(entry, _) = self.library("java.util.Map.Entry", vec![]) {
            if let Some(arguments) = self.above(ty, entry) {
                return arguments.get(place).cloned().unwrap_or(Ty::Unknown);
            }
        }
        if let Ty::Own(..) = self.library("java.util.List", vec![]) {
            let element = self.element(ty);
            if element != Ty::Unknown {
                return element;
            }
        }
        // A data class declares its components in the order of its constructor.
        let members = class.members.iter().map(|&m| (id.0, m));
        for member in members {
            let entry = self.member(member);
            if entry.kind == "new" && (class.is("data") || class.is("case")) {
                let binding = self.binding(*id, arguments);
                let ty = entry.parameters.get(place).map(|p| self.ty((id.0, p.ty)));
                return ty.map_or(Ty::Unknown, |ty| replace(&ty, &binding));
            }
        }
        Ty::Unknown
    }

    /// What the pattern of a Scala class or object binds at a place.
    fn extracted(&self, id: Id, arguments: &[Ty], place: usize) -> Ty {
        let class = self.class(id);
        if class.name.starts_with("Tuple") {
            return arguments.get(place).cloned().unwrap_or(Ty::Unknown);
        }
        if class.is("case") {
            let new = class.members.iter().map(|&m| (id.0, m));
            let new = new.map(|m| self.member(m)).find(|m| m.kind == "new");
            let ty = new.and_then(|m| m.parameters.get(place));
            let ty = ty.map_or(Ty::Unknown, |p| self.ty((id.0, p.ty)));
            return replace(&ty, &self.binding(id, arguments));
        }
        let object = self.counterpart(id).unwrap_or(id);
        let own = self.itself(object);
        let (mut found, _) = self.members(&own, "unapply", "method");
        let repeated = found.is_empty();
        if repeated {
            found = self.members(&own, "unapplySeq", "method").0;
        }
        let [only] = &found[..] else {
            let element = self.element(&Ty::Own(id, arguments.to_vec()));
            return element;
        };
        // An `Option` of the value or of a tuple.
        match close(&self.opened(only, &self.result(only))) {
            Ty::Own(option, all)
                if matches!(self.class(option).name.as_str(), "Option" | "Some") =>
            {
                match &all[..] {
                    // The last part is a sequence of all others.
                    [Ty::Own(tuple, parts)]
                        if repeated
                            && self.class(*tuple).name.starts_with("Tuple")
                            && place + 1 >= parts.len() =>
                    {
                        parts.last().map_or(Ty::Unknown, |last| self.element(last))
                    }
                    [Ty::Own(tuple, parts)] if self.class(*tuple).name.starts_with("Tuple") => {
                        parts.get(place).cloned().unwrap_or(Ty::Unknown)
                    }
                    [value] if repeated => self.element(value),
                    [value] if place == 0 => value.clone(),
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }

    /// Type of a value that is one of these.
    fn join(&self, all: Vec<Ty>) -> Ty {
        let null = all.contains(&Ty::Null);
        let mut left: Vec<Ty> = Vec::new();
        for ty in all {
            if ty == Ty::Unknown {
                return ty;
            }
            if ty != Ty::Null && !left.contains(&ty) {
                left.push(ty);
            }
        }
        let mut left = left.into_iter();
        let Some(first) = left.next() else {
            return Ty::Null;
        };
        let ty = left.fold(first, |a, b| self.common(&a, &b));
        if null {
            self.boxed(ty)
        } else {
            ty
        }
    }

    /// Closest type that both have.
    fn common(&self, a: &Ty, b: &Ty) -> Ty {
        if a == b {
            return a.clone();
        }
        if matches!(a, Ty::Primitive(_)) || matches!(b, Ty::Primitive(_)) {
            if let (Some(x), Some(y)) = (self.unboxed(a), self.unboxed(b)) {
                return self.promote(&x, &y).map_or(Ty::Unknown, |n| primitive(&n));
            }
        }
        if self.fit(a, b, true) == Fit::Yes {
            return a.clone();
        }
        if self.fit(b, a, true) == Fit::Yes {
            return b.clone();
        }
        let Ty::Own(id, arguments) = a else {
            return Ty::Unknown;
        };
        let Some(lineage) = self.lineage(*id) else {
            return Ty::Unknown;
        };
        let binding = self.binding(*id, arguments);
        let bases = lineage.types.iter().skip(1);
        let mut bases = bases.filter(|(base, _)| self.above(b, *base).is_some());
        if self.language(id.0) == "scala" {
            let mut kept: Vec<Ty> = Vec::new();
            for (base, arguments) in bases {
                let hidden = kept.iter().any(|t| self.above(t, *base).is_some());
                if !hidden {
                    let arguments = arguments.iter().map(|a| replace(a, &binding)).collect();
                    kept.push(Ty::Own(*base, arguments));
                }
            }
            return if kept.len() == 1 {
                kept.remove(0)
            } else {
                Ty::All(kept)
            };
        }
        bases.next().map_or(Ty::Unknown, |(base, arguments)| {
            Ty::Own(
                *base,
                arguments.iter().map(|a| replace(a, &binding)).collect(),
            )
        })
    }

    fn promote(&self, a: &str, b: &str) -> Option<String> {
        if a == b {
            return Some(a.to_owned());
        }
        let rank = |name: &str| match name {
            "char" => Some(2),
            _ => NUMBERS.iter().position(|n| *n == name),
        };
        Some(NUMBERS[rank(a)?.max(rank(b)?).max(2)].to_owned())
    }

    fn operator(&self, name: &str, sides: &[Ty]) -> Ty {
        let text = |ty: &Ty| self.is(ty, "java.lang.String");
        match name {
            "==" | "!=" | "===" | "!==" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "!" | "in"
            | "!in" | "is" | "!is" => primitive("boolean"),
            "+" if sides.len() == 2 && sides.iter().any(text) => {
                self.library("java.lang.String", vec![])
            }
            "<<" | ">>" | ">>>" => sides
                .first()
                .and_then(|a| self.promote(&self.unboxed(a)?, "int"))
                .map_or(Ty::Unknown, |n| primitive(&n)),
            _ => {
                let mut names = Vec::new();
                for side in sides {
                    match self.unboxed(side) {
                        Some(name) => names.push(name),
                        None => return Ty::Unknown,
                    }
                }
                let found = match &names[..] {
                    [a, b] if a == "boolean" && b == "boolean" => Some("boolean".to_owned()),
                    [a, b] => self.promote(a, b).and_then(|n| self.promote(&n, "int")),
                    [a] => self.promote(a, "int"),
                    _ => None,
                };
                found.map_or(Ty::Unknown, |n| primitive(&n))
            }
        }
    }

    /// Result of an operator that a class declares.
    fn overloaded(&self, id: Id, name: &str, sides: &[Ty]) -> Ty {
        let name = match name {
            "+" => "plus",
            "-" => "minus",
            "*" => "times",
            "/" => "div",
            "%" => "rem",
            _ => return Ty::Unknown,
        };
        let [left, _] = sides else {
            return Ty::Unknown;
        };
        let (found, _) = self.members(left, name, "method");
        let results: Vec<_> = found.iter().map(|f| self.result(f)).collect();
        match &results[..] {
            [] => {
                // `list + element` of the standard library keeps the type.
                let base = [
                    ("java.util.Set", 1),
                    ("java.util.Collection", 1),
                    ("java.util.Map", 2),
                ];
                for (base, count) in base {
                    if let Ty::Own(base, _) = self.path_type(id.0, base) {
                        if let Some(all) = self.above(left, base).filter(|a| a.len() == count) {
                            let list = self.class(base).name == "Collection";
                            let list = list.then(|| self.library("java.util.List", all.clone()));
                            return list.unwrap_or(Ty::Own(base, all));
                        }
                    }
                }
                Ty::Unknown
            }
            [first, rest @ ..] if rest.iter().all(|r| r == first) => first.clone(),
            _ => Ty::Unknown,
        }
    }

    fn path_type(&self, file: usize, name: &str) -> Ty {
        match self.path(file, name) {
            Den::Type(ty) => ty,
            _ => Ty::Unknown,
        }
    }

    // Names

    pub(super) fn den(&self, id: Id) -> Den {
        if id.1 == 0 {
            return Den::Nothing;
        }
        self.once(&self.dens, (1, id), Den::Nothing, || {
            let row = self.row(id);
            let at = |n: usize| (id.0, row.at[n]);
            match row.op {
                Op::Name => self.lookup(at(0), None, &row.name),
                Op::Captured => match self.lookup(at(0), Some(row.at[1]), &row.name) {
                    Den::Nothing => Den::Value(self.ty(at(2))),
                    found => found,
                },
                Op::Field => self.select(self.den(at(0)), at(1), &row.name),
                Op::Class if row.name == "type" => Den::Type(self.ty(at(0))),
                _ => Den::Value(self.ty(id)),
            }
        })
    }

    /// What a name means in a scope. Variables are found by the readers.
    pub(super) fn lookup(&self, scope: Id, end: Option<usize>, name: &str) -> Den {
        let (file, mut at) = scope;
        let mut open = false;
        let scala = self.language(file) == "scala";
        let object = format!("{name}$");
        while Some(at) != end {
            let entry = self.scope((file, at));
            if let Some(receiver) = self.receiver(file, at) {
                if let Den::Value(found) = self.select(Den::Value(receiver), scope, name) {
                    return Den::Value(found);
                }
            }
            if entry.owner != 0 {
                let owner = (file, entry.owner - 1);
                if let Some(found) = self.property(&self.itself(owner), scope, name) {
                    return Den::Value(found);
                }
                if scala {
                    if let Some(found) = self.inner(owner, &object) {
                        return Den::Type(found);
                    }
                } else if let Some(found) = self
                    .companion(owner)
                    .and_then(|c| self.property(&self.itself(c), scope, name))
                {
                    return Den::Value(found);
                }
                open |= self.lineage(owner).is_none_or(|l| l.open);
            }
            if scala {
                let types = entry.types.iter().map(|&t| (file, t));
                if let Some(found) = types.rev().find(|&t| self.class(t).name == object) {
                    return Den::Type(Ty::Own(found, vec![]));
                }
            }
            let own = entry.members.iter().map(|&m| (file, m));
            for member in own.filter(|&m| self.member(m).name == name) {
                let entry = self.member(member);
                if (entry.kind == "field" || scala && entry.is("bare")) && entry.receiver == 0 {
                    return Den::Value(self.ty((file, entry.result)));
                }
            }
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        if end.is_some() {
            return Den::Nothing;
        }
        for level in self.outside(scope, name) {
            let fields = level.iter().filter(|f| {
                let member = self.member(f.member);
                (member.kind == "field" || scala && member.is("bare")) && member.receiver == 0
            });
            let fields: Vec<_> = fields.collect();
            match fields[..] {
                [] => {}
                [only] => return Den::Value(self.result(only)),
                _ => return Den::Nothing,
            }
        }
        if scala {
            // Packages can be imported.
            for (_, _, import) in self
                .visible_imports(scope)
                .into_iter()
                .filter(|(_, _, i)| i.name == name)
            {
                if let Den::Package(path) = self.path(file, &import.path) {
                    return Den::Package(path);
                }
            }
            if let found @ Ty::Own(..) = self.named(scope, &object) {
                return Den::Type(found);
            }
        }
        match self.named(scope, name) {
            Ty::Unknown => Den::Nothing,
            Ty::External(path) if path == name => match self.path(file, name) {
                Den::Package(path) => Den::Package(path),
                _ if scala && self.relative(scope, name).is_some() => {
                    let path = self.relative(scope, name).unwrap_or_default();
                    self.path(file, &path)
                }
                _ if open || !name.starts_with(char::is_uppercase) => Den::Nothing,
                _ => Den::Type(Ty::External(path)),
            },
            found => Den::Type(found),
        }
    }

    /// Type of a property of a value: a field, a method without parameters in
    /// Scala, or a Java getter in Kotlin.
    fn property(&self, ty: &Ty, scope: Id, name: &str) -> Option<Ty> {
        if self.language(scope.0) == "scala" {
            // The closest member counts, a value or a method without parameters.
            let (mut found, _) = self.shown(ty, name, "method");
            found.retain(|f| {
                self.member(f.member).parameters.is_empty() || self.member(f.member).is("bare")
            });
            found.extend(self.shown(ty, name, "field").0);
            let near = |f: &&Found| f.owner.and_then(|o| self.depth(ty, o));
            let found = found
                .iter()
                .filter(|f| self.accessible(f, scope))
                .min_by_key(near)?;
            return Some(close(&self.opened(found, &self.result(found))));
        }
        let (fields, _) = self.fields(ty, name);
        let mut fields = fields.iter().filter(|f| self.accessible(f, scope));
        if let Some(found) = fields.next() {
            return Some(self.result(found));
        }
        match self.language(scope.0) {
            "kotlin" => {
                let mut upper = name.chars();
                let first = upper.next()?.to_ascii_uppercase();
                let getter = format!("get{first}{}", upper.as_str());
                let names = [getter.as_str(), name];
                let names = &names[..if name.starts_with("is") { 2 } else { 1 }];
                names.iter().find_map(|getter| {
                    let (methods, _) = self.members(ty, getter, "method");
                    let found = methods.iter().find(|f| {
                        self.member(f.member).parameters.is_empty()
                            && self.language(f.member.0) == "java"
                    })?;
                    Some(self.result(found))
                })
            }
            _ => None,
        }
    }

    /// The Scala method without parameters that a name or `owner.name` calls.
    pub(super) fn read(&self, id: Id) -> Option<Found> {
        let row = self.row(id);
        if row.op == Op::Name {
            return match &self.mentioned(id, (id.0, row.at[0]))[..] {
                [only] if matches!(self.den(id), Den::Value(_)) => Some(only.clone()),
                _ => None,
            };
        }
        let scope = (id.0, row.at[1]);
        let ty = match self.den((id.0, row.at[0])) {
            Den::Type(ty) => self.instance(&ty),
            Den::Value(ty) => ty,
            _ => return None,
        };
        let (mut found, _) = self.shown(&ty, &row.name, "method");
        found.retain(|f| {
            let member = self.member(f.member);
            member.parameters.is_empty() || member.is("bare")
        });
        found.extend(self.shown(&ty, &row.name, "field").0);
        let near = |f: &&Found| f.owner.and_then(|o| self.depth(&ty, o));
        let found = found
            .iter()
            .filter(|f| self.accessible(f, scope))
            .min_by_key(near)?;
        (self.member(found.member).kind != "field").then(|| found.clone())
    }

    /// Place of a class among the supertypes of a type.
    fn depth(&self, ty: &Ty, owner: Id) -> Option<usize> {
        match ty {
            Ty::Own(id, _) => self.lineage(*id)?.types.iter().position(|t| t.0 == owner),
            Ty::All(all) => all.iter().filter_map(|t| self.depth(t, owner)).min(),
            _ => None,
        }
    }

    /// Members that Scala shows for a type, also those of the wrappers in `Predef`.
    fn shown(&self, ty: &Ty, name: &str, kind: &str) -> (Vec<Found>, bool) {
        let ty = self.nominal(self.boxed(ty.clone()));
        let (found, open) = self.members(&ty, name, kind);
        if !found.is_empty() {
            return (found, open);
        }
        let wrapper = if self.is(&ty, "java.lang.String") {
            "scala.collection.StringOps"
        } else if self.unboxed(&ty).is_some() {
            "scala.collection.RichInt"
        } else {
            return (found, open);
        };
        (
            self.members(&self.library(wrapper, vec![]), name, kind).0,
            open,
        )
    }

    pub(super) fn select(&self, owner: Den, scope: Id, name: &str) -> Den {
        match owner {
            Den::Package(path) if self.language(scope.0) == "scala" => {
                match self.path(scope.0, &format!("{path}.{name}$")) {
                    Den::Nothing => {}
                    found => return found,
                }
                let known = self.top.get(&path).and_then(|p| p.get(name));
                let known = known.into_iter().flatten().map(|&m| (m.0, self.member(m)));
                let mut known = known.filter(|(_, m)| m.kind == "field" || m.is("bare"));
                match (known.next(), known.next()) {
                    (Some((file, member)), None) => Den::Value(self.ty((file, member.result))),
                    _ => self.path(scope.0, &format!("{path}.{name}")),
                }
            }
            Den::Package(path) => self.path(scope.0, &format!("{path}.{name}")),
            Den::Type(ty) => {
                let Ty::Own(id, _) = &ty else {
                    return match ty {
                        Ty::External(path) if name.starts_with(char::is_uppercase) => {
                            Den::Type(Ty::External(format!("{path}.{name}")))
                        }
                        _ => Den::Nothing,
                    };
                };
                if self.language(id.0) == "java" || self.class(*id).kind == "enum" {
                    let (fields, _) = self.fields(&self.itself(*id), name);
                    if let Some(found) = fields.first() {
                        return Den::Value(self.result(found));
                    }
                }
                if self.language(scope.0) != "scala" {
                    if let Some(found) = self.inner(*id, name) {
                        return Den::Type(found);
                    }
                }
                if self.language(scope.0) == "java" {
                    let object = self.class(*id).kind == "object" && name == "INSTANCE";
                    return if object { Den::Value(ty) } else { Den::Nothing };
                }
                match self.instance(&ty) {
                    Ty::Unknown => Den::Nothing,
                    value => self.select(Den::Value(value), scope, name),
                }
            }
            Den::Value(ty) => {
                if matches!(ty, Ty::Array(_)) && matches!(name, "length" | "size") {
                    return Den::Value(primitive("int"));
                }
                if let Some(found) = self.property(&ty, scope, name) {
                    return Den::Value(found);
                }
                if let Ty::Own(id, _) = &ty {
                    if self.language(scope.0) == "scala" {
                        let object = self.inner(*id, &format!("{name}$"));
                        return match object.or_else(|| self.inner(*id, name)) {
                            Some(found) => Den::Type(found),
                            None => Den::Nothing,
                        };
                    }
                    if self.class(*id).kind == "object" {
                        if let Some(found) = self.inner(*id, name) {
                            return Den::Type(found);
                        }
                    }
                }
                // Extension properties.
                for level in self.outside(scope, name) {
                    let found = level.iter().filter(|f| {
                        let member = self.member(f.member);
                        member.kind == "field"
                            && member.receiver != 0
                            && self.extends(f, &ty) != Fit::No
                    });
                    let found: Vec<_> = found.collect();
                    if let [only] = found[..] {
                        let mut binding = Binding::new();
                        let member = self.member(only.member);
                        let receiver = self.ty((only.member.0, member.receiver));
                        self.unify(&self.opened(only, &receiver), &ty, &mut binding);
                        let result = self.opened(only, &self.result(only));
                        return Den::Value(close(&replace(&result, &binding)));
                    }
                }
                // `outer.new Inner()`
                match &ty {
                    Ty::Own(id, _) if self.language(scope.0) == "java" => {
                        self.inner(*id, name).map_or(Den::Nothing, Den::Type)
                    }
                    _ => Den::Nothing,
                }
            }
            Den::Nothing => Den::Nothing,
        }
    }

    /// First function or property of a package with this name.
    pub(super) fn global(&self, file: usize, package: &str, name: &str) -> Option<Found> {
        let known = self.top.get(package).and_then(|p| p.get(name))?;
        let own = known.iter().copied().filter(|m| !self.files[m.0].library);
        let own: Vec<_> = own.collect();
        let near = self.closest(file, &own).or(own.first().copied())?;
        Some(Found {
            member: near,
            owner: None,
            binding: vec![],
        })
    }

    /// All functions and properties of a package with this name that a file can see.
    /// Of equal ones that several build modules declare, only the closest.
    pub(super) fn globals(&self, file: usize, package: &str, name: &str) -> Vec<Found> {
        let known = self.top.get(package).and_then(|p| p.get(name));
        let known = known.into_iter().flatten().map(|&member| Found {
            member,
            owner: None,
            binding: vec![],
        });
        let own = known.filter(|f| !self.files[f.member.0].library);
        let all: Vec<_> = own.filter(|f| self.accessible(f, (file, 0))).collect();
        let sole = |f: &&Found| {
            let same = all
                .iter()
                .filter(|o| self.overrides(o.member, f.member, &vec![], &vec![]));
            let same: Vec<_> = same.map(|o| o.member).collect();
            self.closest(file, &same) == Some(f.member)
        };
        all.iter().filter(sole).cloned().collect()
    }

    /// Members that imports and packages make visible, in the order of priority.
    fn outside(&self, scope: Id, name: &str) -> Vec<Vec<Found>> {
        let file = scope.0;
        let language = self.language(file);
        let imports = self.visible_imports(scope);
        let mut levels = Vec::new();
        let global = |package: &str, name: &str| -> Vec<Found> {
            let known = self.top.get(package).and_then(|p| p.get(name));
            let known = known.into_iter().flatten();
            let known = known.map(|&member| Found {
                member,
                owner: None,
                binding: vec![],
            });
            known.filter(|f| self.accessible(f, scope)).collect()
        };
        let through = |at: Id, number: usize, path: &str, name: &str| -> Vec<Found> {
            let mut found = Vec::new();
            if language == "scala" {
                let owner = match self.target(at, number, &self.objective(file, path)) {
                    Den::Type(ty @ Ty::Own(..)) | Den::Value(ty) => ty,
                    _ => return found,
                };
                let java = matches!(owner, Ty::Own(id, _) if self.language(id.0) == "java");
                for kind in ["method", "field"] {
                    found.extend(self.members(&owner, name, kind).0);
                }
                // Classes of Java have only static members without a value.
                found.retain(|f| !java || self.member(f.member).is("static"));
                return self.visible(found, scope);
            }
            if let Den::Type(Ty::Own(id, _)) = self.path(file, path) {
                let owner = match self.companion(id) {
                    Some(companion) if language != "java" => companion,
                    _ => id,
                };
                for ty in [owner, id] {
                    for kind in ["method", "field"] {
                        found.extend(self.members(&self.itself(ty), name, kind).0);
                    }
                    if owner == id {
                        break;
                    }
                }
                if language == "java" {
                    found.retain(|f| self.member(f.member).is("static"));
                }
            }
            found
        };
        let mut named = Vec::new();
        for (at, number, import) in imports.iter().filter(|(_, _, i)| i.name == name) {
            if language == "java" && !import.fixed {
                continue;
            }
            if let Some((owner, last)) = import.path.rsplit_once('.') {
                named.extend(global(owner, last));
                named.extend(through(*at, *number, owner, last));
            }
        }
        levels.push(named);
        if language != "java" {
            for package in self.enclosing(scope) {
                levels.push(global(&package, name));
            }
        }
        let mut stars = Vec::new();
        for (at, number, import) in imports.iter().filter(|(_, _, i)| i.opens(name)) {
            if language == "java" && !import.fixed {
                continue;
            }
            stars.extend(global(&import.path, name));
            stars.extend(through(*at, *number, &import.path, name));
        }
        levels.push(stars);
        let mut last = Vec::new();
        for package in super::index::implicit(language) {
            last.extend(global(package, name));
            if language == "scala" {
                last.extend(through((file, 0), 0, package, name));
            }
        }
        levels.push(last);
        for level in &mut levels {
            let mut seen = Vec::new();
            level.retain(|f| {
                let new = !seen.contains(&f.member);
                seen.push(f.member);
                new
            });
            self.nearest(file, level);
        }
        levels.retain(|level| !level.is_empty());
        levels
    }

    /// Keep one of several equal functions that build modules declare.
    fn nearest(&self, file: usize, level: &mut Vec<Found>) {
        if level.len() < 2 || level.iter().any(|f| f.owner.is_some()) {
            return;
        }
        let ids: Vec<_> = level.iter().map(|f| f.member).collect();
        level.retain(|f| {
            let same = ids
                .iter()
                .filter(|m| self.overrides(**m, f.member, &vec![], &vec![]));
            let same: Vec<_> = same.copied().collect();
            same.len() < 2
                || self
                    .closest(file, &same)
                    .is_none_or(|best| best == f.member)
        });
    }

    fn accessible(&self, found: &Found, scope: Id) -> bool {
        if !self.member(found.member).is("private") {
            return true;
        }
        let Some(owner) = found.owner.filter(|o| self.language(o.0) != "scala") else {
            // An object and its class see the private members of each other.
            return found.member.0 == scope.0;
        };
        let around = self.around(scope).map(|t| self.outermost(t));
        around == Some(self.outermost(owner))
    }

    /// Type that a constructor call names.
    pub(super) fn created(&self, id: Id) -> Ty {
        match (self.row(id).op, self.den(id)) {
            (Op::Field, Den::Type(ty)) => ty,
            _ => self.ty(id),
        }
    }

    /// Field that a simple name means.
    pub(super) fn variable(&self, id: Id) -> Option<Found> {
        let row = self.row(id);
        let scope = (id.0, row.at[0]);
        let mut owner = self.around(scope);
        while let Some(ty) = owner {
            let (fields, _) = self.fields(&self.itself(ty), &row.name);
            if let Some(found) = fields.into_iter().find(|f| self.accessible(f, scope)) {
                return Some(found);
            }
            owner = self.outer(ty);
        }
        let levels = self.outside(scope, &row.name).into_iter();
        let mut fields = levels
            .flatten()
            .filter(|f| self.member(f.member).kind == "field");
        fields.next().filter(|_| fields.next().is_none())
    }

    // Functional interfaces

    /// A function type, also for an interface with one abstract method.
    fn function(&self, ty: &Ty) -> Option<Ty> {
        let Ty::Own(id, arguments) = ty else {
            return matches!(ty, Ty::Function(..)).then(|| ty.clone());
        };
        if !matches!(
            self.class(*id).kind.as_str(),
            "interface" | "trait" | "annotation"
        ) {
            return None;
        }
        let lineage = self.lineage(*id)?;
        let outer = self.binding(*id, arguments);
        let mut found: Option<(Id, Binding)> = None;
        let mut known: Vec<(Id, Binding)> = Vec::new();
        for (owner, arguments) in &lineage.types {
            let arguments: Vec<_> = arguments.iter().map(|a| replace(a, &outer)).collect();
            let binding = self.binding(*owner, &arguments);
            for &number in &self.class(*owner).members {
                let member = (owner.0, number);
                let entry = self.member(member);
                if entry.kind != "method"
                    || entry.is("static")
                    || self.is(&Ty::Own(*owner, vec![]), "java.lang.Object")
                {
                    continue;
                }
                let object = matches!(entry.name.as_str(), "equals" | "hashCode" | "toString");
                let same = |(other, b): &(Id, Binding)| self.overrides(*other, member, b, &binding);
                if entry.is("abstract") && !object && !known.iter().any(same) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some((member, binding.clone()));
                }
                known.push((member, binding.clone()));
            }
        }
        let (member, binding) = found?;
        let entry = self.member(member);
        let see = |row: usize| replace(&self.ty((member.0, row)), &binding);
        let parameters = entry.parameters.iter().map(|p| see(p.ty)).collect();
        Some(Ty::Function(None, parameters, Box::new(see(entry.result))))
    }

    /// Whether the first member hides the second one, seen through bindings.
    fn overrides(&self, a: Id, b: Id, first: &Binding, second: &Binding) -> bool {
        let (x, y) = (self.member(a), self.member(b));
        let mixed = self.language(a.0) != self.language(b.0);
        a == b
            // Two overloads of a class are different, also where a type is unknown.
            || (a.0 != b.0 || self.owners.get(&a) != self.owners.get(&b) || !self.owners.contains_key(&a))
                && x.name == y.name
                && x.parameters.len() == y.parameters.len()
                && (x.receiver == 0) == (y.receiver == 0)
                && (x.receiver == 0
                    || self.erase(&self.ty((a.0, x.receiver)))
                        == self.erase(&self.ty((b.0, y.receiver))))
                && x.parameters.iter().zip(&y.parameters).all(|(p, q)| {
                    let p = self.erase(&replace(&self.ty((a.0, p.ty)), first));
                    let q = self.erase(&replace(&self.ty((b.0, q.ty)), second));
                    p == q
                        || match (&p, &q) {
                            (Ty::Own(p, _), Ty::Own(q, _)) => self.same(*p, *q),
                            // A raw supertype leaves its parameters open.
                            (Ty::Unknown, _) | (_, Ty::Unknown) => true,
                            _ => mixed && self.unboxed(&p).is_some() && self.unboxed(&p) == self.unboxed(&q),
                        }
                })
    }

    fn erase(&self, ty: &Ty) -> Ty {
        match ty {
            Ty::Own(id, _) => Ty::Own(*id, vec![]),
            Ty::Param(..) | Ty::Open(..) => {
                let bounds = self.bounds(ty);
                match bounds.first() {
                    Some(bound @ (Ty::Param(..) | Ty::Own(..))) if bound != ty => self.erase(bound),
                    _ => Ty::Unknown,
                }
            }
            Ty::Array(element) => Ty::Array(Box::new(self.erase(element))),
            Ty::Function(_, parameters, _) => Ty::Function(
                None,
                vec![Ty::Unknown; parameters.len()],
                Box::new(Ty::Unknown),
            ),
            _ => ty.clone(),
        }
    }

    // Conversions

    fn fit(&self, parameter: &Ty, argument: &Ty, loose: bool) -> Fit {
        let abstracted = |ty: &Ty| matches!(ty, Ty::Own(id, _) if self.class(*id).kind == "open");
        match (parameter, argument) {
            (Ty::Unknown, _) | (_, Ty::Unknown) => Fit::Maybe,
            (p, a) if p == a => Fit::Yes,
            (p, a) if abstracted(a) && self.is(p, "java.lang.Object") => Fit::Yes,
            (Ty::Open(..), a) if abstracted(a) && self.bounds(parameter).len() < 2 => {
                let bound = self.bounds(parameter).pop();
                bound.map_or(Fit::Yes, |b| self.fit(&b, a, loose))
            }
            (p, a) if abstracted(p) || abstracted(a) => Fit::Maybe,
            (Ty::Primitive(p), a) => {
                let a = match a {
                    Ty::Primitive(name) => Some(name.clone()),
                    Ty::Null => return Fit::No,
                    Ty::Own(..) if loose => self.unboxed(a),
                    _ => None,
                };
                let Some(a) = a else {
                    return Fit::No;
                };
                let rank = |name: &str| NUMBERS.iter().position(|n| *n == name);
                match (rank(p), rank(&a)) {
                    _ if *p == a => Fit::Yes,
                    (Some(p), Some(a)) if a <= p => Fit::Yes,
                    (Some(p), None) if a == "char" && p >= 2 => Fit::Yes,
                    _ => Fit::No,
                }
            }
            (_, Ty::Null) => Fit::Yes,
            (_, Ty::Primitive(name)) => {
                if !loose || name == "void" {
                    return Fit::No;
                }
                match parameter {
                    Ty::External(_) => Fit::No,
                    _ => self.fit(parameter, &self.boxed(argument.clone()), true),
                }
            }
            (Ty::Open(..), _) => {
                let bounds = self.bounds(parameter);
                let fits = bounds
                    .iter()
                    .filter(|b| !partial(b) || matches!(b, Ty::Own(..)));
                fits.map(|b| self.fit(b, argument, loose))
                    .min()
                    .unwrap_or(Fit::Yes)
            }
            (Ty::All(all), _) => {
                let fits = all.iter().map(|p| self.fit(p, argument, loose));
                fits.min().unwrap_or(Fit::Maybe)
            }
            (_, Ty::All(all)) => {
                let fits = all.iter().map(|a| self.fit(parameter, a, loose));
                fits.max().unwrap_or(Fit::Maybe)
            }
            (_, Ty::Open(..)) => Fit::Maybe,
            (_, Ty::Param(..)) => {
                let bounds = self.bounds(argument);
                let fits = bounds.iter().map(|a| self.fit(parameter, a, loose));
                let best = fits.max().unwrap_or(Fit::Maybe);
                if matches!(parameter, Ty::Param(..)) {
                    Fit::Maybe
                } else {
                    best
                }
            }
            (Ty::Param(..), _) => Fit::Maybe,
            (Ty::External(p), Ty::External(a)) if p == a => Fit::Yes,
            (Ty::Own(id, _), Ty::External(path)) => {
                if self.is(parameter, "java.lang.Object") {
                    Fit::Yes
                } else if self.unrelated(*id, path) {
                    Fit::No
                } else {
                    Fit::Maybe
                }
            }
            (_, Ty::External(_)) => Fit::Maybe,
            (Ty::External(_), Ty::Own(id, _)) => match self.lineage(*id) {
                Some(lineage) if !lineage.open => Fit::No,
                _ => Fit::Maybe,
            },
            (Ty::External(_), Ty::Array(_)) => Fit::No,
            (Ty::External(_), _) => Fit::Maybe,
            (Ty::Array(p), Ty::Array(a)) => match (&**p, &**a) {
                (Ty::Primitive(p), Ty::Primitive(a)) if p == a => Fit::Yes,
                (Ty::Primitive(_), Ty::Unknown) | (Ty::Unknown, Ty::Primitive(_)) => Fit::Maybe,
                (Ty::Primitive(_), _) | (_, Ty::Primitive(_)) => Fit::No,
                (p, a) => self.fit(p, a, false),
            },
            (Ty::Own(..), Ty::Array(_)) => {
                let base = [
                    "java.lang.Object",
                    "java.lang.Cloneable",
                    "java.io.Serializable",
                ];
                if base.iter().any(|name| self.is(parameter, name)) {
                    Fit::Yes
                } else {
                    Fit::No
                }
            }
            (Ty::Array(_), _) => Fit::No,
            (_, Ty::Function(first, own, result)) => match self.function(parameter) {
                Some(Ty::Function(receiver, wanted, expected)) => {
                    let count = wanted.len() + usize::from(receiver.is_some());
                    let nothing = |t: &Ty| *t == primitive("void");
                    if count != own.len() + usize::from(first.is_some())
                        || nothing(result) && !nothing(&expected)
                    {
                        Fit::No
                    } else {
                        Fit::Yes
                    }
                }
                _ if self.is(parameter, "java.lang.Object") => Fit::Yes,
                _ => Fit::No,
            },
            (Ty::Function(..), Ty::Own(id, _))
                if self.language(id.0) == "scala"
                    && self.applied(parameter, argument).is_some() =>
            {
                Fit::Yes
            }
            (Ty::Function(..), Ty::Own(id, _)) => match self.lineage(*id) {
                Some(lineage) if !lineage.open => Fit::No,
                _ => Fit::Maybe,
            },
            (Ty::Own(base, wanted), Ty::Own(id, _)) => {
                if let Some(own) = self.above(argument, *base) {
                    // Wildcards are not kept, so a subtype can be an argument too.
                    let differs = |(p, a): (&Ty, &Ty)| {
                        matches!((p, a), (Ty::Own(..), Ty::Own(..)))
                            && self.fit(p, a, false) == Fit::No
                            && self.fit(a, p, false) == Fit::No
                    };
                    let other = wanted.iter().zip(&own).any(differs);
                    return if other { Fit::Maybe } else { Fit::Yes };
                }
                // A library type has no supertype in the project.
                let own = self.language(id.0) == "scala" && !self.files[base.0].library;
                match self.lineage(*id) {
                    Some(lineage) if !lineage.open || own && !lineage.vague => Fit::No,
                    _ => Fit::Maybe,
                }
            }
            _ => Fit::Maybe,
        }
    }

    /// A Scala value with an `apply` as a function of the wanted shape.
    fn applied(&self, wanted: &Ty, value: &Ty) -> Option<Ty> {
        let Ty::Own(trait_, _) = self.nominal(wanted.clone()) else {
            return None;
        };
        let mut all = self.above(value, trait_)?;
        let result = all.pop()?;
        Some(Ty::Function(None, all, Box::new(result)))
    }

    /// Whether a type outside of the snapshot cannot be a subtype.
    fn unrelated(&self, base: Id, path: &str) -> bool {
        let name = self.full_name(base);
        if self.files[base.0].library {
            // Final types.
            return name == "java.lang.String" || self.unboxed(&Ty::Own(base, vec![])).is_some();
        }
        // A library does not know the types of the project, but a generated type
        // of the project does.
        let root = |name: &str| {
            name.split('.')
                .take(2)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        path.contains('.') && root(path) != root(&name)
    }

    /// Whether an extension belongs to a type.
    fn extends(&self, found: &Found, ty: &Ty) -> Fit {
        let member = self.member(found.member);
        let receiver = self.ty((found.member.0, member.receiver));
        if self.language(found.member.0) == "kotlin" {
            // A `Byte` is no `Int` here, as it is as an argument in Java.
            if let (Some(own), Some(given)) = (self.unboxed(&receiver), self.unboxed(ty)) {
                return if own == given { Fit::Yes } else { Fit::No };
            }
        }
        self.fit(&self.opened(found, &receiver), ty, true)
    }

    /// Fit of a row, which can be a lambda or a method reference.
    fn accepts(&self, parameter: &Ty, id: Id, loose: bool) -> Fit {
        let row = self.row(id);
        match row.op {
            Op::Argument => return self.accepts(parameter, (id.0, row.at[0]), loose),
            Op::Lambda | Op::Method => {}
            Op::Either => {
                let fits = row
                    .at
                    .iter()
                    .map(|&r| self.accepts(parameter, (id.0, r), loose));
                return fits.min().unwrap_or(Fit::Maybe);
            }
            Op::Call | Op::New => {
                let mut ty = self.rough(id);
                if partial(&ty) {
                    ty = self.finish(id, usize::MAX, false);
                }
                return self.fit(parameter, &ty, loose);
            }
            // An `Int` literal can be another number.
            Op::Primitive if row.name == "int" && self.language(id.0) != "java" => {
                return match self.unboxed(parameter).as_deref() {
                    Some("long" | "short" | "byte" | "float" | "double") => Fit::Maybe,
                    _ => self.fit(parameter, &self.ty(id), loose),
                };
            }
            _ => return self.fit(parameter, &self.ty(id), loose),
        }
        if matches!(
            parameter,
            Ty::Unknown | Ty::External(_) | Ty::Param(..) | Ty::Open(..)
        ) {
            return Fit::Maybe;
        }
        let Some(Ty::Function(receiver, wanted, result)) = self.function(parameter) else {
            let any = self.language(id.0) != "java" && self.is(parameter, "java.lang.Object");
            return if any { Fit::Yes } else { Fit::No };
        };
        let nothing = *result == primitive("void");
        if row.op == Op::Method {
            let owner = self.den((id.0, row.at[1]));
            if let (Den::Type(Ty::Array(_)), "new") = (&owner, row.name.as_str()) {
                return if wanted.len() == 1 { Fit::Yes } else { Fit::No };
            }
            let found = self.referents(id);
            if found.is_empty() {
                return Fit::Maybe;
            }
            let typed = matches!(owner, Den::Type(_));
            let takes = |f: &Found| {
                let member = self.member(f.member);
                let instance = typed && !member.is("static") && member.kind != "new";
                member.is("variadic")
                    || wanted.len() == member.parameters.len() + usize::from(instance)
            };
            if !found.iter().any(takes) {
                return Fit::No;
            }
            let [only] = &found[..] else {
                return Fit::Yes;
            };
            // Only a method without overloads tells its types.
            let member = self.member(only.member);
            let skip = usize::from(typed && !member.is("static") && member.kind != "new");
            let clash = wanted.iter().skip(skip).enumerate().any(|(at, want)| {
                let own = || self.erase(&self.wanted(only, at, false));
                matches!(want, Ty::Primitive(_))
                    && matches!(own(), Ty::Primitive(_))
                    && self.fit(&own(), want, true) == Fit::No
            });
            if !member.is("variadic") && clash {
                return Fit::No;
            }
            let void = self.ty((only.member.0, member.result)) == primitive("void");
            return if void && !nothing && member.kind != "new" {
                Fit::No
            } else {
                Fit::Yes
            };
        }
        let count = row.at[2];
        if self.language(id.0) != "java" {
            let implicit = row.name == "implicit" && wanted.len() < 2 || row.name == "cases";
            let extra = usize::from(receiver.is_some() && count == wanted.len() + 1);
            return if implicit || count == wanted.len() + extra {
                Fit::Yes
            } else {
                Fit::No
            };
        }
        if count != wanted.len() {
            return Fit::No;
        }
        let shape = match row.name.as_str() {
            "block" => nothing,
            "value" | "expression" => !nothing,
            "statement" if !nothing => {
                // A call without a result cannot give one.
                count != 0 || self.ty((id.0, row.at[0])) != primitive("void")
            }
            _ => true,
        };
        if !shape {
            return Fit::No;
        }
        // Parameters with a type have to be the same.
        for (at, want) in wanted.iter().enumerate() {
            let own = (id.0, row.at[3 + at]);
            if self.row(own).op != Op::Parameter {
                let own = self.erase(&self.ty(own));
                let want = self.erase(want);
                if matches!((&own, &want), (Ty::Primitive(_), _) | (_, Ty::Primitive(_)))
                    && own != want
                    && want != Ty::Unknown
                {
                    return Fit::No;
                }
            }
        }
        Fit::Yes
    }

    // Overloads

    /// Type parameters of the called method as unknowns of the call.
    fn opened(&self, found: &Found, ty: &Ty) -> Ty {
        let member = self.member(found.member);
        let mut binding = Binding::new();
        let mut add = |scope: Id| {
            for (name, _) in &self.scope(scope).generics {
                binding.push((
                    Ty::Param(scope, name.clone()),
                    Ty::Open(scope, name.clone()),
                ));
            }
        };
        let own = (found.member.0, member.scope);
        let class = found.owner.map(|o| (o.0, self.class(o).scope));
        if Some(own) != class && self.scope(own).owner == 0 && own.1 != 0 {
            add(own);
        }
        if let (true, Some(class)) = (member.kind == "new", class) {
            add(class);
        }
        replace(ty, &binding)
    }

    /// Parameter for each argument, or None if the number does not match.
    fn assign(&self, found: &Found, call: &Call<'_>, spread: bool) -> Option<Vec<usize>> {
        let member = self.member(found.member);
        let list = &member.parameters;
        let variadic = member.is("variadic");
        let mut used = vec![false; list.len()];
        let mut result = Vec::new();
        let count = call.arguments.len();
        // The last lambda of Kotlin follows the argument list.
        let named = |at: usize| {
            let row = self.row((call.id.0, call.arguments[at]));
            (row.op == Op::Argument).then_some(row.name.as_str())
        };
        let mut next = 0;
        for at in 0..count {
            let place = match named(at) {
                Some("") => list.len().checked_sub(1)?,
                Some(name) => list.iter().position(|p| p.name == name)?,
                None => {
                    let repeated = list
                        .get(next)
                        .is_some_and(|p| variadic && self.repeats(member, p));
                    let place = next;
                    if !(repeated && (spread || self.language(call.id.0) != "java")) {
                        next += 1;
                    }
                    place
                }
            };
            if place >= list.len()
                || used[place] && !(variadic && self.repeats(member, &list[place]))
            {
                return None;
            }
            if named(at).is_some() {
                next = place + 1;
            }
            used[place] = true;
            result.push(place);
        }
        let missing = |(at, p): (usize, &Parameter)| {
            !used[at]
                && !(variadic && spread && self.repeats(member, p))
                && !self.optional(found, at)
        };
        let missing = list.iter().enumerate().any(missing);
        (!missing).then_some(result)
    }

    /// Whether a parameter has a default value. An override in Kotlin inherits it.
    fn optional(&self, found: &Found, at: usize) -> bool {
        let member = self.member(found.member);
        let scala = self.language(found.member.0) == "scala" && member.kind == "method";
        if member.parameters[at].optional || !member.is("override") && !scala {
            return member.parameters[at].optional;
        }
        let Some(owner) = found.owner else {
            return false;
        };
        let (all, _) = self.members(&self.itself(owner), &member.name, "method");
        all.iter().any(|base| {
            let other = self.member(base.member);
            other.parameters.get(at).is_some_and(|p| p.optional)
                && self.overrides(found.member, base.member, &found.binding, &base.binding)
        })
    }

    fn repeats(&self, member: &Member, parameter: &Parameter) -> bool {
        // Kotlin marks the parameter itself, elsewhere it is the last one.
        match member.marks.iter().find_map(|m| m.strip_prefix("vararg ")) {
            Some(name) => parameter.name == name,
            None => member
                .parameters
                .last()
                .is_some_and(|p| std::ptr::eq(p, parameter)),
        }
    }

    /// Type of the parameter that takes an argument.
    fn wanted(&self, found: &Found, place: usize, spread: bool) -> Ty {
        let member = self.member(found.member);
        let Some(parameter) = member.parameters.get(place) else {
            return Ty::Unknown;
        };
        let ty = replace(&self.ty((found.member.0, parameter.ty)), &found.binding);
        let ty = self.opened(found, &ty);
        match ty {
            Ty::Array(element)
                if spread && member.is("variadic") && self.repeats(member, parameter) =>
            {
                *element
            }
            _ => ty,
        }
    }

    /// Candidates of a call, grouped by priority.
    fn levels(&self, call: &Call<'_>) -> Vec<Vec<Found>> {
        let java = self.language(call.id.0) == "java";
        if self.language(call.id.0) == "scala" {
            return self.reachable(call);
        }
        let op = self.row(call.id).op;
        if op == Op::New {
            let ty = self.created((call.id.0, call.receiver));
            return vec![self.constructors(&ty)];
        }
        if op == Op::Apply {
            let name = if self.language(call.id.0) == "kotlin" {
                "invoke"
            } else {
                "apply"
            };
            let ty = self.ty((call.id.0, call.receiver));
            let (found, open) = self.members(&ty, name, "method");
            if found.is_empty()
                && !open
                && !call.name.is_empty()
                && !matches!(ty, Ty::Unknown | Ty::Function(..))
            {
                return self.unqualified(&Call {
                    receiver: 0,
                    ..*call
                });
            }
            return vec![self.visible(found, call.scope)];
        }
        if call.receiver == 0 {
            return self.unqualified(call);
        }
        let receiver = self.den((call.id.0, call.receiver));
        let mut levels = Vec::new();
        let ty = match receiver {
            Den::Value(ty) => ty,
            Den::Type(ty) => {
                let (mut found, _) = self.members(&ty, call.name, "method");
                if !java {
                    if let Ty::Own(id, _) = &ty {
                        let object = self.class(*id).kind == "object";
                        found.retain(|f| object || self.member(f.member).is("static"));
                        // A nested class is constructed through its owner.
                        if let Some(inner) = self.inner(*id, call.name) {
                            found.extend(self.constructed(&inner));
                        }
                    }
                }
                if java && found.is_empty() {
                    // `@JvmStatic` in a Kotlin companion.
                    let own = match &ty {
                        Ty::Own(id, _) => self.companion(*id),
                        _ => None,
                    };
                    found = own.map_or(vec![], |c| {
                        self.members(&self.itself(c), call.name, "method").0
                    });
                }
                levels.push(self.visible(found, call.scope));
                if java {
                    return levels;
                }
                self.instance(&ty)
            }
            Den::Package(path) => {
                if let Den::Type(ty) = self.path(call.id.0, &format!("{path}.{}", call.name)) {
                    levels.push(self.constructed(&ty));
                }
                let known = self.top.get(&path).and_then(|p| p.get(call.name));
                let known = known.into_iter().flatten().map(|&member| Found {
                    member,
                    owner: None,
                    binding: vec![],
                });
                levels.push(known.collect());
                return levels;
            }
            Den::Nothing => return levels,
        };
        if ty == Ty::Unknown {
            return levels;
        }
        let ty = if java { ty } else { self.boxed(ty) };
        if self.language(call.id.0) == "kotlin" && matches!(call.name, "and" | "or" | "xor") {
            // Members of `Int` and `Long`, which count before every extension.
            let own = self.unboxed(&ty).filter(|n| matches!(&**n, "int" | "long"));
            if let (Some(own), [only]) = (own, call.arguments) {
                if self.unboxed(&self.ty((call.id.0, *only))) == Some(own) {
                    return levels;
                }
            }
        }
        let (mut found, open) = self.members(&ty, call.name, "method");
        if self.language(call.id.0) == "kotlin" {
            found.retain(|f| !self.foreign(f));
            if self.hides(&ty, call.name) {
                found.clear();
            }
        }
        let unknown = found.is_empty() && open && !matches!(ty, Ty::Array(_) | Ty::Function(..));
        if java && unknown {
            return levels;
        }
        levels.push(self.visible(found, call.scope));
        if !java {
            let mut more = self.extensions(call, &ty);
            if unknown {
                // A member would hide them, so they have to be made for the type.
                more.iter_mut()
                    .for_each(|l| l.retain(|f| self.extends(f, &ty) == Fit::Yes));
            }
            levels.extend(more);
        }
        levels
    }

    /// Candidates of a call in Scala.
    fn reachable(&self, call: &Call<'_>) -> Vec<Vec<Found>> {
        let (file, mut at) = call.scope;
        match self.row(call.id).op {
            Op::New => {
                let ty = self.created((file, call.receiver));
                return vec![self.constructors(&ty)];
            }
            Op::Apply => {
                if let Some((found, _)) = self.curried(call.id) {
                    return vec![vec![found]];
                }
                let value = match self.den((file, call.receiver)) {
                    Den::Value(ty) | Den::Type(ty) => ty,
                    _ => return vec![],
                };
                return vec![self.applying(&value, call)];
            }
            _ => {}
        }
        if call.receiver != 0 {
            return match self.den((file, call.receiver)) {
                Den::Value(ty) => vec![self.through(&ty, call, false)],
                Den::Type(ty) => vec![self.through(&ty, call, true)],
                Den::Package(path) => {
                    let known = self.top.get(&path).and_then(|p| p.get(call.name));
                    let known: Vec<_> = known
                        .into_iter()
                        .flatten()
                        .map(|&member| Found {
                            member,
                            owner: None,
                            binding: vec![],
                        })
                        .collect();
                    if !known.is_empty() {
                        return vec![self.direct(known, call)];
                    }
                    match self.select(Den::Package(path), call.scope, call.name) {
                        Den::Type(ty) | Den::Value(ty) => vec![self.applying(&ty, call)],
                        _ => vec![],
                    }
                }
                Den::Nothing => vec![],
            };
        }
        let object = format!("{}$", call.name);
        loop {
            let entry = self.scope((file, at));
            let mut receivers = Vec::from_iter(self.receiver(file, at));
            if entry.owner != 0 && receivers.is_empty() {
                receivers.push(self.itself((file, entry.owner - 1)));
            }
            for ty in receivers {
                let found = self.through(&ty, call, false);
                if !found.is_empty() {
                    return vec![found];
                }
                // A name that is not called.
                if self.property(&ty, call.scope, call.name).is_some() {
                    return vec![];
                }
            }
            if entry.owner == 0 && at != 0 {
                let own = entry.members.iter().map(|&member| Found {
                    member: (file, member),
                    owner: None,
                    binding: vec![],
                });
                let own = own.filter(|f| self.member(f.member).name == call.name);
                let own: Vec<_> = own.collect();
                if !own.is_empty() {
                    return vec![self.direct(own, call)];
                }
            }
            if at != 0 {
                let types = entry.types.iter().map(|&t| (file, t));
                if let Some(ty) = types.rev().find(|&t| self.class(t).name == object) {
                    return vec![self.applying(&self.itself(ty), call)];
                }
            }
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        let mut levels = self.outside(call.scope, call.name);
        let ty = match self.named(call.scope, &object) {
            Ty::Own(id, _) => Some(id),
            _ => match self.named(call.scope, call.name) {
                Ty::Own(id, _) => Some(id),
                _ => None,
            },
        };
        let library = |f: &Found| self.files[f.member.0].library;
        if let Some(ty) = ty {
            let hidden = levels
                .first()
                .is_some_and(|l| self.files[ty.0].library && !l.iter().all(library));
            if !hidden {
                return vec![self.applying(&Ty::Own(ty, vec![]), call)];
            }
        }
        levels.truncate(1);
        levels
            .into_iter()
            .map(|level| self.direct(level, call))
            .collect()
    }

    /// Methods of a value or object with the name of a call, or the `apply` of what
    /// the name stands for.
    fn through(&self, ty: &Ty, call: &Call<'_>, typed: bool) -> Vec<Found> {
        let mut found = self.shown(ty, call.name, "method").0;
        if let (true, Ty::Own(id, _)) = (typed, ty) {
            if self.language(id.0) == "java" {
                found.retain(|f| self.member(f.member).is("static"));
            } else if self.class(*id).kind != "object" {
                let Some(object) = self.companion(*id) else {
                    return vec![];
                };
                return self.through(&self.itself(object), call, false);
            }
        }
        let found = self.visible(found, call.scope);
        if !found.is_empty() {
            return self.direct(found, call);
        }
        match self.select(Den::Value(ty.clone()), call.scope, call.name) {
            Den::Type(ty) | Den::Value(ty) => self.applying(&ty, call),
            _ => vec![],
        }
    }

    /// Methods that take the arguments themselves. The result of a method without
    /// parameters, or a value, takes them with its `apply`.
    fn direct(&self, mut found: Vec<Found>, call: &Call<'_>) -> Vec<Found> {
        let takes = |f: &Found| {
            let member = self.member(f.member);
            member.kind == "method" && (!member.is("bare") || !member.parameters.is_empty())
        };
        // `x.foo[T]` has no arguments.
        let typed = !call.types.is_empty() && call.arguments.is_empty();
        let suits = |f: &Found| {
            let fits = |spread| {
                let places = self.assign(f, call, spread);
                places.is_some_and(|p| self.suits(call, f, &p, true, spread) != Fit::No)
            };
            fits(false) || self.member(f.member).is("variadic") && fits(true)
        };
        // `x.*(y)` can be `(x.*)(y)` if there is also a `*` with parameters.
        let plain = !found.iter().all(takes) && !found.iter().any(|f| takes(f) && suits(f));
        if typed || !plain && found.iter().any(takes) {
            found.retain(|f| takes(f) || typed && self.member(f.member).kind == "method");
            return found;
        }
        found.retain(|f| !takes(f));
        match &found[..] {
            [only, ..] => {
                let ty = close(&self.opened(only, &self.result(only)));
                self.applying(&ty, call)
            }
            [] => found,
        }
    }

    fn applying(&self, ty: &Ty, call: &Call<'_>) -> Vec<Found> {
        let object = match ty {
            Ty::Own(id, _) if self.class(*id).kind == "class" => self.den_object(call, *id),
            _ => None,
        };
        let ty = object.map_or_else(|| ty.clone(), |o| self.itself(o));
        let (found, _) = self.shown(&ty, "apply", "method");
        self.visible(found, call.scope)
    }

    /// Object that a call names by the class next to it.
    fn den_object(&self, call: &Call<'_>, class: Id) -> Option<Id> {
        let named = self.class(class).name == call.name && !call.name.is_empty();
        named.then(|| self.counterpart(class)).flatten()
    }

    /// The method that takes another argument list, and the values of its type
    /// parameters after the lists before it.
    fn curried(&self, id: Id) -> Option<(Found, Binding)> {
        let (found, binding, _) = self.stage(id, 0)?;
        Some((found, binding))
    }

    fn stage(&self, id: Id, nesting: usize) -> Option<(Found, Binding, usize)> {
        let row = self.row(id);
        if row.op != Op::Apply || self.language(id.0) != "scala" || nesting > 8 {
            return None;
        }
        let callee = (id.0, *row.at.get(1)?);
        let (found, binding, depth) = match self.row(callee).op {
            Op::Call | Op::New => {
                let found = self.choice(callee);
                let [only] = &found[..] else { return None };
                let call = self.call(callee)?;
                (only.clone(), self.infer(&call, only, usize::MAX, false), 0)
            }
            Op::Apply => {
                let (found, mut binding, depth) = self.stage(callee, nesting + 1)?;
                self.consume(callee, &found, depth, &mut binding, true);
                (found, binding, depth + 1)
            }
            _ => return None,
        };
        self.member(found.member).more.get(depth)?;
        Some((found, binding, depth))
    }

    /// Bind type parameters by the arguments of a later list.
    fn consume(&self, id: Id, found: &Found, depth: usize, binding: &mut Binding, lambdas: bool) {
        let Some(list) = self.member(found.member).more.get(depth) else {
            return;
        };
        let arguments = &self.row(id).at[2..];
        for late in [false, true] {
            for (&row, parameter) in arguments.iter().zip(list) {
                let row = (id.0, row);
                if matches!(self.row(row).op, Op::Lambda | Op::Method) != late || late && !lambdas {
                    continue;
                }
                let wanted = replace(&self.ty((found.member.0, parameter.ty)), &found.binding);
                self.unify(&self.opened(found, &wanted), &self.ty(row), binding);
            }
        }
    }

    /// Whether Kotlin has its own type instead of the one in the JDK, without this method.
    fn hides(&self, ty: &Ty, name: &str) -> bool {
        let known = [
            "get",
            "compareTo",
            "equals",
            "hashCode",
            "toString",
            "subSequence",
            "plus",
        ];
        let own = self.is(ty, "java.lang.String") || self.unboxed(ty).is_some();
        own && !known.contains(&name)
    }

    /// Whether only `Object` in Java has this method, not `Any` in Kotlin.
    fn foreign(&self, found: &Found) -> bool {
        let object = [
            "notify",
            "notifyAll",
            "wait",
            "getClass",
            "clone",
            "finalize",
        ];
        object.contains(&self.member(found.member).name.as_str())
            && found
                .owner
                .is_some_and(|owner| self.full_name(owner) == "java.lang.Object")
    }

    /// Kotlin extensions of a type that a call can mean.
    fn extensions(&self, call: &Call<'_>, ty: &Ty) -> Vec<Vec<Found>> {
        let (file, mut at) = call.scope;
        let mut levels = Vec::new();
        let extension = |f: &Found| {
            let member = self.member(f.member);
            member.kind == "method" && member.receiver != 0 && self.extends(f, ty) != Fit::No
        };
        loop {
            let entry = self.scope((file, at));
            let mut found = Vec::new();
            if entry.owner != 0 {
                let own = self.itself((file, entry.owner - 1));
                found = self.members(&own, call.name, "method").0;
            } else if at != 0 {
                found.extend(entry.members.iter().map(|&member| Found {
                    member: (file, member),
                    owner: None,
                    binding: vec![],
                }));
                found.retain(|f| self.member(f.member).name == call.name);
            }
            if let Some(own) = self.receiver(file, at) {
                found.extend(self.members(&own, call.name, "method").0);
            }
            found.retain(extension);
            levels.push(found);
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        for mut level in self.outside(call.scope, call.name) {
            level.retain(extension);
            levels.push(level);
        }
        levels
    }

    fn constructors(&self, ty: &Ty) -> Vec<Found> {
        let Ty::Own(id, _) = ty else {
            return vec![];
        };
        let members = self.class(*id).members.iter().map(|&m| (id.0, m));
        members
            .filter(|&m| self.member(m).kind == "new")
            .map(|member| Found {
                member,
                owner: Some(*id),
                binding: vec![],
            })
            .collect()
    }

    /// Constructors for `Name()` in Kotlin and Scala.
    fn constructed(&self, ty: &Ty) -> Vec<Found> {
        match ty {
            Ty::Own(id, _) if self.class(*id).kind != "object" => self.constructors(ty),
            _ => vec![],
        }
    }

    pub(super) fn visible(&self, mut found: Vec<Found>, scope: Id) -> Vec<Found> {
        found.retain(|f| self.accessible(f, scope));
        let mut kept: Vec<Found> = Vec::new();
        for item in found {
            let same = kept
                .iter_mut()
                .find(|k| self.overrides(k.member, item.member, &k.binding, &item.binding));
            match same {
                Some(first) => {
                    if self.replaces(&item, first) {
                        *first = item;
                    }
                }
                None => kept.push(item),
            }
        }
        kept
    }

    /// Whether a member that was found later is the one that counts: it is declared
    /// in a subtype, or in the project while the first is an equal one of the JDK.
    fn replaces(&self, later: &Found, first: &Found) -> bool {
        let (Some(owner), Some(base)) = (later.owner, first.owner) else {
            return false;
        };
        if owner == base {
            return false;
        }
        if self.above(&Ty::Own(owner, vec![]), base).is_some() {
            return true;
        }
        let overridden = self.above(&Ty::Own(base, vec![]), owner).is_some();
        if overridden
            || [later, first]
                .iter()
                .any(|f| !self.member(f.member).is("abstract"))
        {
            return false;
        }
        // Of equal abstract methods, javac takes the one with the narrower result,
        // then the one with fewer supertypes above it, then the last by name.
        let (own, other) = (self.result(later), self.result(first));
        let narrows = |a: &Ty, b: &Ty| self.fit(b, a, false) == Fit::Yes;
        match (narrows(&own, &other), narrows(&other, &own)) {
            (true, false) => true,
            (false, true) => false,
            _ => {
                let key = |ty: Id| (std::cmp::Reverse(self.rank(ty)), self.full_name(ty));
                key(owner) > key(base)
            }
        }
    }

    /// Length of the longest way to the root type.
    fn rank(&self, ty: Id) -> usize {
        let supers = self.class(ty).supers.iter();
        let ranks = supers.filter_map(|&row| match self.ty((ty.0, row)) {
            Ty::Own(base, _) if base != ty => Some(self.rank(base) + 1),
            _ => None,
        });
        ranks
            .max()
            .unwrap_or_else(|| usize::from(!self.is(&Ty::Own(ty, vec![]), "java.lang.Object")))
    }

    fn unqualified(&self, call: &Call<'_>) -> Vec<Vec<Found>> {
        let (file, mut at) = call.scope;
        let java = self.language(file) == "java";
        let mut levels = Vec::new();
        loop {
            let entry = self.scope((file, at));
            let mut receivers = Vec::new();
            receivers.extend(self.receiver(file, at));
            if entry.owner != 0 {
                let owner = (file, entry.owner - 1);
                receivers.push(self.itself(owner));
                if !java {
                    // Companions of superclasses are in scope too.
                    let lineage = self.lineage(owner);
                    let above = lineage.iter().flat_map(|l| &l.types);
                    let classes =
                        above.filter(|(t, _)| self.class(*t).kind != "interface" || *t == owner);
                    let found = classes.filter_map(|(t, _)| self.companion(*t));
                    receivers.extend(found.map(|c| self.itself(c)));
                }
            }
            for ty in receivers {
                let (mut found, open) = self.members(&ty, call.name, "method");
                found.retain(|f| java || !self.foreign(f));
                if found.is_empty() {
                    // An unknown supertype could have it.
                    if open && java {
                        return levels;
                    }
                    if !java {
                        let mut more = self.extensions(call, &ty);
                        if open {
                            more.iter_mut()
                                .for_each(|l| l.retain(|f| self.extends(f, &ty) == Fit::Yes));
                        }
                        levels.extend(more);
                    }
                    continue;
                }
                levels.push(self.visible(found, call.scope));
                if java {
                    return levels;
                }
            }
            if entry.owner == 0 && at != 0 {
                let own = entry.members.iter().map(|&member| Found {
                    member: (file, member),
                    owner: None,
                    binding: vec![],
                });
                levels.push(
                    own.filter(|f| {
                        let member = self.member(f.member);
                        member.name == call.name && member.kind == "method"
                    })
                    .collect(),
                );
            }
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        if !java {
            let ty = self.named(call.scope, call.name);
            levels.push(self.constructed(&ty));
        }
        for mut level in self.outside(call.scope, call.name) {
            level.retain(|f| {
                let member = self.member(f.member);
                member.kind == "method" && member.receiver == 0
            });
            levels.push(level);
        }
        levels
    }

    /// Members that a call can mean. One is certain.
    pub(super) fn choice(&self, id: Id) -> Rc<Vec<Found>> {
        self.once(&self.choices, (2, id), Rc::default(), || {
            let Some(call) = self.call(id) else {
                return Rc::default();
            };
            let java = self.language(id.0) == "java";
            if self.row(id).op == Op::Apply {
                if let Some((found, _)) = self.curried(id) {
                    return Rc::new(vec![found]);
                }
            }
            let mut levels = self.levels(&call).into_iter();
            while let Some(level) = levels.next() {
                if level.is_empty() {
                    continue;
                }
                let found = self.pick(&call, level);
                if java || !found.is_empty() {
                    let kotlin = self.language(id.0) == "kotlin" && call.receiver != 0;
                    let member = match &found[..] {
                        [only] if kotlin && !self.certain(&call, only) => Some(only),
                        _ => None,
                    };
                    if let Some(member) = member {
                        // Nobody declares an extension that a member always hides.
                        let mut later = levels.map(|mut level| {
                            level.retain(|f| self.rivals(f, member));
                            self.pick(&call, level)
                        });
                        if let Some(other) = later.find(|found| !found.is_empty()) {
                            let certain = matches!(&other[..], [only] if self.certain(&call, only));
                            return Rc::new(if certain {
                                other
                            } else {
                                [found, other].concat()
                            });
                        }
                    }
                    return Rc::new(found);
                }
            }
            Rc::default()
        })
    }

    /// Whether an extension is made for the class that declares a member, and not for
    /// a supertype, whose other subtypes can need it.
    fn rivals(&self, extension: &Found, member: &Found) -> bool {
        let row = self.member(extension.member).receiver;
        let Some(owner) = member.owner.filter(|_| row != 0) else {
            return false;
        };
        self.above(&self.ty((extension.member.0, row)), owner)
            .is_some()
    }

    /// Whether the arguments of a call are known to have the types of the parameters.
    fn certain(&self, call: &Call<'_>, found: &Found) -> bool {
        [false, true].iter().any(|&spread| {
            let places = self.assign(found, call, spread);
            places.is_some_and(|p| self.suits(call, found, &p, true, spread) == Fit::Yes)
        })
    }

    fn pick(&self, call: &Call<'_>, mut level: Vec<Found>) -> Vec<Found> {
        let java = self.language(call.id.0) == "java";
        let scala = self.language(call.id.0) == "scala";
        // `expect` and `actual` declare one function for several platforms.
        let shared = |f: &Found| {
            ["expect", "actual"]
                .iter()
                .any(|m| self.member(f.member).is(m))
        };
        if level.len() > 1 && level.iter().any(shared) {
            let all = level.clone();
            level.retain(|own| {
                let equal = all.iter().filter(|f| {
                    f.member == own.member
                        || self.overrides(f.member, own.member, &f.binding, &own.binding)
                });
                let equal: Vec<Id> = equal.map(|f| f.member).collect();
                equal.len() == 1 || self.closest(call.id.0, &equal) == Some(own.member)
            });
        }
        let mut fits = Vec::new();
        for found in level {
            let member = self.member(found.member);
            if !java {
                let generics = self.scope((found.member.0, member.scope)).generics.len();
                let typed = member.kind == "method" && !call.types.is_empty();
                if member.is("hidden") || typed && generics != call.types.len() {
                    continue;
                }
            }
            let plain = self.assign(&found, call, false);
            let spread = if member.is("variadic") {
                self.assign(&found, call, true)
            } else {
                None
            };
            if plain.is_some() || spread.is_some() {
                fits.push((found, plain, spread));
            }
        }
        if let [(found, plain, long)] = &fits[..] {
            // Kotlin goes on with the next receiver if the types are wrong.
            let some = |places: &Option<Vec<usize>>, spread| {
                let fit = |places: &Vec<usize>| self.suits(call, found, places, true, spread);
                places.as_ref().is_some_and(|p| fit(p) != Fit::No)
            };
            // Scala can convert an argument.
            if java || scala || some(plain, false) || some(long, true) {
                return vec![found.clone()];
            }
            return vec![];
        }
        // Nothing is more specific than the types of the arguments themselves.
        let exact = |(found, plain, _): &(Found, Option<Vec<usize>>, _)| {
            let places = plain.as_ref()?;
            let same = call.arguments.iter().zip(places).all(|(&row, &place)| {
                let ty = self.ty((call.id.0, row));
                !partial(&ty) && ty == self.wanted(found, place, false)
            });
            same.then_some(())
        };
        if (java || scala) && !call.arguments.is_empty() {
            let mut same = (0..fits.len()).filter(|&at| exact(&fits[at]).is_some());
            if let (Some(at), None) = (same.next(), same.next()) {
                return vec![fits.swap_remove(at).0];
            }
        }
        // An argument for which all have the same type tells nothing.
        let places =
            |f: &(Found, Option<Vec<usize>>, Option<Vec<usize>>)| f.1.clone().or(f.2.clone());
        let same = |at: usize| {
            let mut wanted = fits.iter().map(|f| {
                let place = places(f).map_or(0, |p| p[at]);
                self.wanted(&f.0, place, f.1.is_none())
            });
            let first = wanted.next();
            first != Some(Ty::Unknown) && wanted.all(|ty| Some(ty) == first)
        };
        let telling: Vec<usize> = (0..call.arguments.len()).filter(|&at| !same(at)).collect();
        let phases = if java { &PHASES[..] } else { &PHASES[1..] };
        let mut all: Vec<usize> = Vec::new();
        for &(loose, spread) in phases {
            let mut some = Vec::new();
            for (at, (found, plain, long)) in fits.iter().enumerate() {
                let Some(places) = (if spread { long } else { plain }) else {
                    continue;
                };
                if self.suits(call, found, places, loose, spread) != Fit::No {
                    let fit = self.matches(call, found, places, loose, spread, &telling);
                    some.push((at, fit, places));
                }
            }
            for (at, fit, places) in &some {
                let own = (&fits[*at].0, *places);
                let best = *fit == Fit::Yes
                    && some.iter().all(|(other, fit, places)| {
                        let other = (&fits[*other].0, *places);
                        std::ptr::eq(own.0, other.0)
                            || self.narrower(call, own, other, spread)
                            // If both could be meant, the call would not compile.
                            || *fit == Fit::Maybe && self.apart(call, own, other, spread)
                    });
                // An earlier phase that may apply goes first.
                if best && all.is_empty() {
                    return vec![fits.swap_remove(*at).0];
                }
            }
            all.extend(some.iter().map(|s| s.0));
            all.sort_unstable();
            all.dedup();
            if some.iter().any(|s| s.1 == Fit::Yes) {
                break;
            }
        }
        // Without one that fits as it is, a string can become a sequence.
        if scala && all.is_empty() {
            let string = |ty: &Ty| self.is(ty, "java.lang.String");
            let char = self.library("java.lang.Character", vec![]);
            let text = self.library("scala.collection.immutable.IndexedSeq", vec![char]);
            let fit = |ty: &Ty, row: Id| match self.accepts(ty, row, true) {
                Fit::No if string(&self.ty(row)) => self.fit(ty, &text, true),
                fit => fit,
            };
            all.extend((0..fits.len()).filter(|&at| {
                let Some(places) = &fits[at].1 else {
                    return false;
                };
                let mut each = call.arguments.iter().zip(places);
                each.all(|(&row, &p)| {
                    fit(&self.wanted(&fits[at].0, p, false), (call.id.0, row)) != Fit::No
                })
            }));
        }
        let mut at = 0;
        fits.retain(|_| {
            at += 1;
            all.contains(&(at - 1))
        });
        fits.into_iter().map(|f| f.0).collect()
    }

    fn suits(
        &self,
        call: &Call<'_>,
        found: &Found,
        places: &[usize],
        loose: bool,
        spread: bool,
    ) -> Fit {
        let all: Vec<_> = (0..places.len()).collect();
        self.matches(call, found, places, loose, spread, &all)
    }

    /// Worst fit of some arguments.
    fn matches(
        &self,
        call: &Call<'_>,
        found: &Found,
        places: &[usize],
        loose: bool,
        spread: bool,
        some: &[usize],
    ) -> Fit {
        let each = some.iter().map(|&at| {
            let (row, place) = ((call.id.0, call.arguments[at]), places[at]);
            // `*array` in Kotlin takes the whole parameter.
            let whole = self.row(row).op == Op::Spread;
            self.accepts(&self.wanted(found, place, spread && !whole), row, loose)
        });
        each.min().unwrap_or(Fit::Yes)
    }

    /// Whether the first candidate is at least as specific as the second one.
    fn narrower(
        &self,
        call: &Call<'_>,
        (a, first): (&Found, &Vec<usize>),
        (b, second): (&Found, &Vec<usize>),
        spread: bool,
    ) -> bool {
        let java = self.language(call.id.0) == "java";
        let mut equal = true;
        for (at, &row) in call.arguments.iter().enumerate() {
            let p = self.wanted(a, first[at], spread);
            let q = self.wanted(b, second[at], spread);
            let row = self.row((call.id.0, row));
            let rigid = replace_open(&p);
            if self.fit(&q, &rigid, !java) == Fit::Yes {
                equal &= self.fit(&p, &replace_open(&q), !java) == Fit::Yes;
                continue;
            }
            // Of two functional interfaces, the one with a result is preferred.
            let lambda = matches!(row.op, Op::Lambda | Op::Method);
            let better = lambda
                && match (self.function(&p), self.function(&q)) {
                    (Some(Ty::Function(_, x, r)), Some(Ty::Function(_, y, s))) => {
                        let void = |t: &Ty| *t == primitive("void");
                        let flat = |t: &Ty| matches!(t, Ty::Primitive(_));
                        let value = row.op == Op::Lambda
                            && matches!(self.ty((call.id.0, row.at[0])), Ty::Primitive(_));
                        // Only a lambda whose parameters have types is compared.
                        let exact = || self.referents((call.id.0, call.arguments[at])).len() == 1;
                        let typed = if row.op == Op::Method {
                            exact()
                        } else {
                            x.is_empty()
                                || row.at[3..]
                                    .iter()
                                    .all(|&p| self.row((call.id.0, p)).op != Op::Parameter)
                        };
                        x.len() == y.len()
                            && typed
                            && (void(&s) && !void(&r)
                                || !void(&r) && self.fit(&s, &r, false) == Fit::Yes
                                || value && flat(&r) && !flat(&s))
                    }
                    _ => false,
                };
            if !better {
                return false;
            }
            equal = false;
        }
        // Equal parameters: a method that is not generic or variadic goes first.
        if !equal {
            return true;
        }
        let (x, y) = (self.member(a.member), self.member(b.member));
        let rank = |f: &Found, m: &Member, places: &[usize]| {
            let generic = !self.scope((f.member.0, m.scope)).generics.is_empty();
            let rest = m
                .parameters
                .iter()
                .enumerate()
                .filter(|(at, _)| !places.contains(at));
            let defaults =
                rest.filter(|(_, p)| p.optional || !(m.is("variadic") && self.repeats(m, p)));
            (
                m.is("variadic"),
                defaults.count(),
                generic && m.kind != "new" && !java,
            )
        };
        if a.owner.is_some() && b.owner.is_some() && x.is("abstract") != y.is("abstract") {
            return y.is("abstract");
        }
        if java {
            return x.parameters.len() >= y.parameters.len();
        }
        rank(a, x, first) < rank(b, y, second) || x.receiver != 0 && self.tighter(a, b)
    }

    /// Whether the second candidate cannot be more specific than the first one.
    fn apart(
        &self,
        call: &Call<'_>,
        (a, first): (&Found, &Vec<usize>),
        (b, second): (&Found, &Vec<usize>),
        spread: bool,
    ) -> bool {
        let java = self.language(call.id.0) == "java";
        (0..call.arguments.len()).any(|at| {
            let wanted =
                |found, places: &[usize]| replace_open(&self.wanted(found, places[at], spread));
            let (p, q) = (wanted(a, first), wanted(b, second));
            // Lambdas prefer by their results.
            self.function(&p).is_none() && self.fit(&p, &q, !java) == Fit::No
        })
    }

    fn tighter(&self, a: &Found, b: &Found) -> bool {
        let own = |f: &Found| {
            let member = self.member(f.member);
            self.opened(f, &self.ty((f.member.0, member.receiver)))
        };
        let (p, q) = (own(a), own(b));
        self.fit(&q, &replace_open(&p), true) == Fit::Yes
            && self.fit(&p, &replace_open(&q), true) != Fit::Yes
    }

    // Inference

    fn unify(&self, parameter: &Ty, argument: &Ty, binding: &mut Binding) {
        match (parameter, argument) {
            (_, Ty::Unknown | Ty::Null) => {}
            (Ty::Open(..), _) => {
                let argument = self.boxed(argument.clone());
                let old = binding
                    .iter()
                    .find(|(p, _)| p == parameter)
                    .map(|b| b.1.clone());
                let value = match old {
                    None => argument,
                    Some(old) if partial(&old) && !partial(&argument) => argument,
                    Some(old) if partial(&argument) => old,
                    Some(old) => self.common(&old, &argument),
                };
                bind(binding, parameter, value);
            }
            (Ty::Array(p), Ty::Array(a)) => self.unify(p, a, binding),
            (Ty::All(all), _) => all.iter().for_each(|p| self.unify(p, argument, binding)),
            (_, Ty::Function(first, own, result)) => {
                if let Some(Ty::Function(receiver, wanted, expected)) = self.function(parameter) {
                    let own: Vec<_> = first.iter().map(|r| &**r).chain(own).collect();
                    let wanted = receiver.iter().map(|r| &**r).chain(&wanted);
                    let skip = own.len().abs_diff(wanted.clone().count());
                    for (p, a) in wanted.skip(skip).zip(own) {
                        self.unify(p, a, binding);
                    }
                    self.unify(&expected, result, binding);
                }
            }
            (Ty::Function(..), Ty::Own(id, _)) if self.language(id.0) == "scala" => {
                if let Some(value) = self.applied(parameter, argument) {
                    self.unify(parameter, &value, binding);
                }
            }
            (Ty::Own(base, parameters), _) if !parameters.is_empty() => {
                let argument = self.boxed(argument.clone());
                if let Some(arguments) = self.above(&argument, *base) {
                    for (p, a) in parameters.iter().zip(&arguments) {
                        self.unify(p, a, binding);
                    }
                }
            }
            _ => {}
        }
    }

    /// Bind what is still open so that the result becomes the expected type.
    fn demand(&self, result: &Ty, expected: &Ty, binding: &mut Binding) {
        match (result, expected) {
            (_, Ty::Unknown | Ty::Null) => {}
            (Ty::Open(..), _) => {
                let known = binding.iter().any(|(p, v)| p == result && !partial(v));
                if !known && !partial(expected) && *expected != primitive("void") {
                    bind(binding, result, self.boxed(expected.clone()));
                }
            }
            (Ty::Array(r), Ty::Array(e)) => self.demand(r, e, binding),
            (Ty::Own(id, _), Ty::Own(base, arguments)) => {
                // Express the result as the expected type.
                let Some(own) = self.above(result, *base) else {
                    return;
                };
                let _ = id;
                for (r, e) in own.iter().zip(arguments) {
                    self.demand(r, e, binding);
                }
            }
            (Ty::Function(_, p, r), Ty::Function(_, q, s)) => {
                for (p, q) in p.iter().zip(q) {
                    self.demand(p, q, binding);
                }
                self.demand(r, s, binding);
            }
            _ => {}
        }
    }

    /// Values of the type parameters of a call. Lambdas count from the first one
    /// up to `end`, because later ones can depend on earlier ones.
    fn infer(&self, call: &Call<'_>, found: &Found, end: usize, expected: bool) -> Binding {
        let member = self.member(found.member);
        let mut binding = Binding::new();
        let scope = (found.member.0, member.scope);
        for ((name, _), &row) in self.scope(scope).generics.iter().zip(call.types) {
            bind(
                &mut binding,
                &Ty::Open(scope, name.clone()),
                self.ty((call.id.0, row)),
            );
        }
        if member.kind == "new" {
            let ty = self.created((call.id.0, call.receiver));
            if let Ty::Own(id, arguments) = &ty {
                let own = (id.0, self.class(*id).scope);
                for ((name, _), value) in self.scope(own).generics.iter().zip(arguments) {
                    bind(&mut binding, &Ty::Open(own, name.clone()), value.clone());
                }
            }
        }
        if member.receiver != 0 {
            let receiver = self.opened(found, &self.ty((found.member.0, member.receiver)));
            self.unify(&receiver, &self.receiving(call, found), &mut binding);
        }
        let plain = self.assign(found, call, false);
        let spread = member.is("variadic") && {
            let last = call.arguments.last().map(|&row| (call.id.0, row));
            plain.is_none()
                || call.arguments.len() != member.parameters.len()
                || last.is_some_and(|row| {
                    let whole = self.wanted(found, member.parameters.len() - 1, false);
                    self.row(row).op != Op::Spread && self.accepts(&whole, row, true) == Fit::No
                })
        };
        let places = if spread {
            self.assign(found, call, true)
        } else {
            plain
        };
        let places = places.unwrap_or_default();
        for late in [false, true] {
            for (at, (&row, &place)) in call.arguments.iter().zip(&places).enumerate() {
                let row = (call.id.0, row);
                let inner = match self.row(row).op {
                    Op::Argument => (row.0, self.row(row).at[0]),
                    _ => row,
                };
                if matches!(self.row(inner).op, Op::Lambda | Op::Method) != late
                    || late && at >= end
                {
                    continue;
                }
                let wanted = self.wanted(found, place, spread);
                if !partial(&wanted) {
                    continue;
                }
                let own = match self.row(inner).op {
                    Op::Call | Op::New if end != usize::MAX => self.rough(inner),
                    _ => self.ty(inner),
                };
                self.unify(&wanted, &own, &mut binding);
            }
        }
        if expected && call.expected != 0 {
            let result = self.opened(found, &self.outcome_of(call, found));
            let wanted = replace(&result, &binding);
            if partial(&wanted) {
                self.demand(&result, &self.ty((call.id.0, call.expected)), &mut binding);
            }
        }
        binding
    }

    /// Type of the receiver that an extension is called on.
    fn receiving(&self, call: &Call<'_>, found: &Found) -> Ty {
        if call.receiver != 0 {
            return self.ty((call.id.0, call.receiver));
        }
        let (file, mut at) = call.scope;
        loop {
            let entry = self.scope((file, at));
            if let Some(ty) = self.receiver(file, at) {
                if self.extends(found, &ty) != Fit::No {
                    return ty;
                }
            }
            if entry.owner != 0 {
                let ty = self.itself((file, entry.owner - 1));
                if self.extends(found, &ty) != Fit::No {
                    return ty;
                }
            }
            if at == 0 {
                return Ty::Unknown;
            }
            at = entry.parent;
        }
    }

    /// Declared result of a candidate before inference.
    fn outcome_of(&self, call: &Call<'_>, found: &Found) -> Ty {
        let member = self.member(found.member);
        match (member.kind.as_str(), found.owner) {
            ("new", Some(owner)) => self.itself(owner),
            _ if member.name == "getClass" && member.parameters.is_empty() => {
                let own = match call.receiver {
                    0 => self.this(call.scope),
                    row => self.ty((call.id.0, row)),
                };
                self.library("java.lang.Class", vec![own])
            }
            _ => self.result(found),
        }
    }

    /// Type of a call without looking at lambdas and the expected type.
    fn rough(&self, id: Id) -> Ty {
        self.finish(id, 0, false)
    }

    fn outcome(&self, id: Id) -> Ty {
        self.finish(id, usize::MAX, true)
    }

    fn finish(&self, id: Id, end: usize, expected: bool) -> Ty {
        let Some(call) = self.call(id) else {
            return Ty::Unknown;
        };
        let found = self.choice(id);
        if self.row(id).op == Op::Apply {
            if let Some((found, mut binding, depth)) = self.stage(id, 0) {
                self.consume(id, &found, depth, &mut binding, true);
                let result = self.opened(&found, &self.outcome_of(&call, &found));
                return close(&replace(&result, &binding));
            }
        }
        if found.is_empty() {
            let callee = (id.0, call.receiver);
            if let ("scala", [only]) = (self.language(id.0), call.arguments) {
                // Operators of numbers.
                if call.name.starts_with(|c: char| !c.is_alphanumeric()) && call.receiver != 0 {
                    let name = if call.name.starts_with(['&', '|', '^']) {
                        "+"
                    } else {
                        call.name
                    };
                    return self.operator(name, &[self.ty(callee), self.ty((id.0, *only))]);
                }
            }
            return match self.row(id).op {
                Op::New => self.created(callee),
                Op::Apply => match self.ty(callee) {
                    Ty::Function(_, _, result) => *result,
                    Ty::Array(element) => *element,
                    _ => Ty::Unknown,
                },
                // Arrays have a public `clone`.
                _ => match (call.name, self.ty(callee)) {
                    ("clone", ty @ Ty::Array(_)) => ty,
                    ("get", Ty::Array(element)) => *element,
                    _ => self.invoked(&call),
                },
            };
        }
        if let (true, "clone") = (call.receiver != 0, call.name) {
            if let ty @ Ty::Array(_) = self.ty((id.0, call.receiver)) {
                return ty;
            }
        }
        let results = found.iter().map(|f| {
            let result = self.opened(f, &self.outcome_of(&call, f));
            if !partial(&result) {
                return result;
            }
            let binding = self.infer(&call, f, end, expected);
            close(&replace(&result, &binding))
        });
        let mut results: Vec<_> = results.collect();
        let first = results.remove(0);
        if results.iter().all(|r| *r == first) {
            first
        } else {
            Ty::Unknown
        }
    }

    /// Result of calling a variable, a property or a class without constructor.
    fn invoked(&self, call: &Call<'_>) -> Ty {
        if self.language(call.id.0) == "java" {
            // Getter of a Kotlin property.
            let name = call
                .name
                .strip_prefix("get")
                .filter(|_| call.arguments.is_empty());
            let Some(name) = name.filter(|n| !n.is_empty()) else {
                return Ty::Unknown;
            };
            let name = format!("{}{}", name[..1].to_lowercase(), &name[1..]);
            let owner = match call.receiver {
                0 => self.this(call.scope),
                row => self.ty((call.id.0, row)),
            };
            let (fields, _) = self.fields(&owner, &name);
            let found = fields
                .iter()
                .find(|f| self.language(f.member.0) == "kotlin");
            return found.map_or(Ty::Unknown, |f| self.result(f));
        }
        let found = match call.receiver {
            0 => self.lookup(call.scope, None, call.name),
            row => self.select(self.den((call.id.0, row)), call.scope, call.name),
        };
        match found {
            Den::Value(Ty::Function(_, _, result)) => *result,
            Den::Value(Ty::Array(element)) => *element,
            Den::Type(ty @ Ty::Own(..)) => ty,
            _ => Ty::Unknown,
        }
    }

    /// Interface whose name is called with a lambda in Kotlin.
    pub(super) fn converted(&self, id: Id) -> Option<Ty> {
        let call = self.call(id).filter(|_| self.language(id.0) == "kotlin")?;
        if self.row(id).op != Op::Call || call.arguments.len() != 1 {
            return None;
        }
        let found = match call.receiver {
            0 => self.named(call.scope, call.name),
            row => match self.select(self.den((id.0, row)), call.scope, call.name) {
                Den::Type(ty) => ty,
                _ => return None,
            },
        };
        let interface = matches!(&found, Ty::Own(id, _) if self.class(*id).kind == "interface");
        interface.then_some(found)
    }

    /// Type that a call wants for an argument.
    fn slot(&self, id: Id, at: usize) -> Ty {
        let Some(call) = self.call(id) else {
            return Ty::Unknown;
        };
        let found = self.choice(id);
        if self.row(id).op == Op::Apply {
            if let Some((found, mut binding, depth)) = self.stage(id, 0) {
                self.consume(id, &found, depth, &mut binding, false);
                let list = &self.member(found.member).more[depth];
                let ty = list
                    .get(at)
                    .map_or(Ty::Unknown, |p| self.ty((found.member.0, p.ty)));
                let ty = self.opened(&found, &replace(&ty, &found.binding));
                return close(&replace(&ty, &binding));
            }
        }
        if found.is_empty() {
            if self.row(id).op == Op::Apply {
                return match self.ty((id.0, call.receiver)) {
                    Ty::Function(_, parameters, _) => {
                        parameters.get(at).cloned().unwrap_or(Ty::Unknown)
                    }
                    _ => Ty::Unknown,
                };
            }
            return self.converted(id).unwrap_or(Ty::Unknown);
        }
        let wanted = found.iter().map(|f| {
            let member = self.member(f.member);
            let plain = self.assign(f, &call, false);
            let long = self.assign(f, &call, true);
            let place = plain.or(long).and_then(|p| p.get(at).copied());
            let Some(place) = place else {
                return Ty::Unknown;
            };
            let repeated = member.is("variadic") && self.repeats(member, &member.parameters[place]);
            let ty = self.wanted(f, place, repeated);
            if !partial(&ty) {
                return ty;
            }
            let binding = self.infer(&call, f, at, true);
            close(&replace(&ty, &binding))
        });
        let mut wanted: Vec<_> = wanted.collect();
        if wanted.is_empty() {
            return Ty::Unknown;
        }
        let first = wanted.remove(0);
        let shape = self.function(&first);
        // Functional interfaces with the same parameters are as good as one.
        let same = |other: &Ty| {
            *other == first
                || match (&shape, self.function(other)) {
                    (Some(Ty::Function(a, p, _)), Some(Ty::Function(b, q, _))) => {
                        *a == b && *p == q
                    }
                    _ => false,
                }
        };
        if wanted.iter().all(same) {
            first
        } else {
            Ty::Unknown
        }
    }

    // Method references

    /// Methods that a name without arguments means in Scala. A value hides them.
    pub(super) fn mentioned(&self, id: Id, scope: Id) -> Vec<Found> {
        let row = self.row(id);
        let name = row.name.as_str();
        let of = |ty: &Ty| {
            let mut found = self.shown(ty, name, "method").0;
            found.extend(self.shown(ty, name, "field").0);
            found.retain(|f| self.accessible(f, scope));
            let near = |f: &Found| f.owner.and_then(|o| self.depth(ty, o));
            let value = |f: &Found| self.member(f.member).kind == "field";
            let first = found
                .iter()
                .filter(|f| value(f))
                .min_by_key(|f| near(f))
                .map(near);
            let hidden = first.is_some_and(|v| found.iter().all(|f| value(f) || near(f) > v));
            found.retain(|f| !value(f) && !hidden);
            (hidden, self.visible(found, scope))
        };
        if row.op != Op::Name && row.at[1] != 0 {
            return match self.den((id.0, row.at[1])) {
                Den::Type(ty) => of(&self.instance(&ty)).1,
                Den::Value(ty) => of(&ty).1,
                Den::Package(path) => self.global(id.0, &path, name).into_iter().collect(),
                Den::Nothing => vec![],
            };
        }
        let (file, mut at) = scope;
        loop {
            let entry = self.scope((file, at));
            let own = entry.owner.checked_sub(1).map(|t| self.itself((file, t)));
            if let Some(ty) = self.receiver(file, at).or(own) {
                let (hidden, found) = of(&ty);
                if hidden || !found.is_empty() {
                    return found;
                }
            } else if at != 0 {
                let own = entry.members.iter().map(|&m| (file, m));
                let mut own = own.filter(|&m| self.member(m).name == name).peekable();
                if own.peek().is_some() {
                    let found = own.map(|member| Found {
                        member,
                        owner: None,
                        binding: vec![],
                    });
                    return found
                        .filter(|f| self.member(f.member).kind != "field")
                        .collect();
                }
            }
            if at == 0 {
                break;
            }
            at = entry.parent;
        }
        let mut found = self
            .outside(scope, name)
            .into_iter()
            .next()
            .unwrap_or_default();
        found.retain(|f| self.member(f.member).kind == "method");
        found
    }

    /// Methods of the name that a reference gives.
    pub(super) fn referents(&self, id: Id) -> Vec<Found> {
        let row = self.row(id);
        let scope = (id.0, row.at[0]);
        let java = self.language(id.0) == "java";
        if self.language(id.0) == "scala" {
            return self.mentioned(id, scope);
        }
        if row.at[1] == 0 {
            // `::name` in Kotlin.
            let mut found = Vec::new();
            let call = Call {
                id,
                scope,
                name: &row.name,
                receiver: 0,
                expected: 0,
                types: &[],
                arguments: &[],
            };
            for level in self.unqualified(&call) {
                if !level.is_empty() {
                    found = level;
                    break;
                }
            }
            return found;
        }
        let (ty, typed) = match self.den((id.0, row.at[1])) {
            Den::Type(ty) => (ty, true),
            Den::Value(ty) => (ty, false),
            _ => return vec![],
        };
        if row.name == "new" {
            return self.constructors(&ty);
        }
        let mut found = self.visible(self.members(&ty, &row.name, "method").0, scope);
        if found.is_empty() && typed && !java {
            // The name of a class is also its companion.
            let own = match &ty {
                Ty::Own(id, _) => self.companion(*id),
                _ => None,
            };
            found = own.map_or(vec![], |c| {
                self.members(&self.itself(c), &row.name, "method").0
            });
        }
        if !typed && java {
            found.retain(|f| !self.member(f.member).is("static"));
        }
        if found.is_empty() && !java {
            let call = Call {
                id,
                scope,
                name: &row.name,
                receiver: row.at[1],
                expected: 0,
                types: &[],
                arguments: &[],
            };
            let levels = self.extensions(&call, &ty);
            found = levels
                .into_iter()
                .find(|l| !l.is_empty())
                .unwrap_or_default();
        }
        found
    }

    /// The method that a reference means where a function type is expected.
    pub(super) fn referent(&self, id: Id) -> Vec<Found> {
        let mut found = self.referents(id);
        if found.len() < 2 {
            return found;
        }
        let row = self.row(id);
        let expected = self.function(&self.ty((id.0, row.at[2])));
        let Some(Ty::Function(_, wanted, _)) = expected else {
            return found;
        };
        let typed = matches!(self.den((id.0, row.at[1])), Den::Type(_));
        let rate = |f: &Found, loose: bool, long: bool| {
            let member = self.member(f.member);
            let fixed = member.is("static") || member.kind == "new" || !typed;
            let given = if fixed {
                &wanted[..]
            } else {
                wanted.get(1..).unwrap_or_default()
            };
            let count = member.parameters.len();
            let fits = if long {
                member.is("variadic") && given.len() + 1 >= count
            } else {
                given.len() == count
            };
            if !fits || !fixed && wanted.is_empty() {
                return Fit::No;
            }
            let each = given.iter().enumerate();
            let each = each
                .map(|(at, a)| self.fit(&self.wanted(f, at.min(count.max(1) - 1), long), a, loose));
            each.min().unwrap_or(Fit::Yes)
        };
        let same = found.iter().position(|f| {
            let count = self.member(f.member).parameters.len();
            let equal =
                |at: usize| !partial(&wanted[at]) && self.wanted(f, at, false) == wanted[at];
            count == wanted.len() && (0..count).all(equal)
        });
        if let ("scala", Some(at)) = (self.language(id.0), same) {
            return vec![found.swap_remove(at)];
        }
        for (loose, long) in [(false, false), (true, false), (true, true)] {
            let rated: Vec<_> = found.iter().map(|f| rate(f, loose, long)).collect();
            if !long && rated.iter().all(|r| *r == Fit::No) {
                continue;
            }
            let mut at = 0;
            let sure: Vec<_> = (0..found.len()).filter(|&i| rated[i] == Fit::Yes).collect();
            let mut keep: Vec<_> = (0..found.len()).filter(|&i| rated[i] != Fit::No).collect();
            // The most specific one of those that apply.
            let best = sure.iter().find(|&&i| {
                keep.iter().all(|&j| {
                    let count = |k: usize| self.member(found[k].member).parameters.len();
                    i == j
                        || count(i) == count(j)
                            && (0..count(i)).all(|n| {
                                let p = replace_open(&self.wanted(&found[i], n, long));
                                self.fit(&self.wanted(&found[j], n, long), &p, false) == Fit::Yes
                            })
                })
            });
            if let Some(&best) = best {
                keep = vec![best];
            }
            found.retain(|_| {
                at += 1;
                keep.contains(&(at - 1))
            });
            return found;
        }
        found
    }

    fn reference(&self, id: Id) -> Ty {
        let row = self.row(id);
        let found = self.referent(id);
        let expected = self.function(&self.ty((id.0, row.at[2])));
        let wanted = match expected {
            Some(Ty::Function(_, wanted, _)) => Some(wanted),
            _ => None,
        };
        let owner = self.den((id.0, row.at[1]));
        let [only] = &found[..] else {
            // A class without a declared constructor.
            if let (0, "new", Den::Type(ty)) = (found.len(), row.name.as_str(), owner) {
                let parameters = wanted.unwrap_or_default();
                return Ty::Function(None, parameters, Box::new(ty));
            }
            return Ty::Unknown;
        };
        let member = self.member(only.member);
        let typed = matches!(owner, Den::Type(_));
        let instance = typed && !member.is("static") && member.kind != "new";
        let mut parameters: Vec<_> = (0..member.parameters.len())
            .map(|at| self.wanted(only, at, false))
            .collect();
        let mut result = match (&owner, member.kind.as_str()) {
            (Den::Type(ty), "new") => match ty {
                Ty::Own(id, all) if all.is_empty() => self.opened(only, &self.itself(*id)),
                _ => ty.clone(),
            },
            _ => self.opened(only, &self.result(only)),
        };
        if instance {
            let own = match &owner {
                Den::Type(ty) => ty.clone(),
                _ => Ty::Unknown,
            };
            // `Type::method` of a generic type takes its arguments from the value.
            if let (Ty::Own(base, all), Some(first)) =
                (&own, wanted.as_ref().and_then(|w| w.first()))
            {
                if all.is_empty() {
                    if let Some(all) = self.above(first, *base) {
                        let binding = self.binding(*base, &all);
                        result = replace(&result, &binding);
                    }
                }
            }
            parameters.insert(0, own);
        }
        let mut binding = Binding::new();
        for (p, a) in parameters.iter().zip(wanted.iter().flatten()) {
            self.unify(p, a, &mut binding);
        }
        let see = |ty: &Ty| close(&replace(ty, &binding));
        Ty::Function(
            None,
            parameters.iter().map(see).collect(),
            Box::new(see(&result)),
        )
    }
}

/// The open type parameters of a method as if they were given.
fn replace_open(ty: &Ty) -> Ty {
    match ty {
        Ty::Open(scope, name) => Ty::Param(*scope, name.clone()),
        Ty::Own(id, all) => Ty::Own(*id, all.iter().map(replace_open).collect()),
        Ty::Array(element) => Ty::Array(Box::new(replace_open(element))),
        _ => ty.clone(),
    }
}
