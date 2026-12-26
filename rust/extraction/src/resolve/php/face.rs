// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["php"]` that other files can ask for: classes, functions and aliases
//! with the rows that they lead to. Types of members can come from code and comments, so
//! this is read from the rows and not from the text.
use super::{number, rows, text};
use crate::value::{json, Value};
use std::collections::{BTreeSet, HashMap};

const FIELDS: &[&str] = &["n", "k", "l", "b", "i", "u", "m", "f", "c", "x", "as", "if"];

/// Places of row numbers in a row. `None` if it is of an unknown kind.
fn places(row: &Value) -> Option<&'static [usize]> {
    if row.is_null() {
        return Some(&[]);
    }
    Some(match row[0].as_str()? {
        "X" | "C" | "Q" | "self" | "static" | "parent" => &[],
        "U" | "I" | "A" | "S" | "O" | "E" | "[]" | "P" | "K" => &[1],
        "N" | "L" => &[1, 2],
        "M" | "SM" => &[1, 3],
        "T" | "F" => &[3],
        _ => return None,
    })
}

/// Give a row number, or each of a list of them, to `each`.
fn one_or_all(value: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    if value.is_array() {
        value.as_array_mut().into_iter().flatten().for_each(each);
    } else if !value.is_null() {
        each(value);
    }
}

/// Rows with new numbers in the order in which they are reached.
struct Reached<'f> {
    facts: &'f Value,
    place: HashMap<usize, usize>,
    rows: Vec<usize>,
}

impl<'f> Reached<'f> {
    fn new(facts: &'f Value) -> Self {
        // Row zero stays the first.
        Self {
            facts,
            place: HashMap::from([(0, 0)]),
            rows: vec![0],
        }
    }

    fn renumber(&mut self, at: &mut Value) {
        let old = number(at);
        let new = *self.place.entry(old).or_insert(self.rows.len());
        if new == self.rows.len() {
            self.rows.push(old);
        }
        *at = new.into();
    }

    fn rows(mut self) -> Option<Vec<Value>> {
        let mut shown = Vec::new();
        while let Some(at) = self.rows.get(shown.len()).copied() {
            let mut own = self.facts["types"].as_array()?.get(at)?.clone();
            for place in places(&own)? {
                if let Some(value) = own.as_array_mut().and_then(|row| row.get_mut(*place)) {
                    one_or_all(value, &mut |at| self.renumber(at));
                }
            }
            if matches!(own[0].as_str(), Some("self" | "static" | "parent")) {
                own[1] = self.facts["classes"][number(&own[1])]["n"].clone();
            }
            shown.push(own);
        }
        Some(shown)
    }
}

fn each_value(map: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    let keys = map.as_object().into_iter().flat_map(|map| map.iter());
    let keys: Vec<String> = keys.map(|(key, _)| key.to_owned()).collect();
    for key in keys {
        each(&mut map[key.as_str()]);
    }
}

/// What other files see, with lines of the file in it (see `lines`).
pub fn face(facts: &Value) -> Option<Value> {
    if facts.is_null() {
        return Some(Value::Null);
    }
    let known = ["classes", "functions", "aliases", "types"];
    let mut all = facts.as_object()?.iter();
    if !all.all(|(key, _)| known.contains(&key)) {
        return None;
    }
    let mut reached = Reached::new(facts);
    let mut classes = Vec::new();
    for own in rows(&facts["classes"]) {
        if !(own.as_object()?.iter()).all(|(key, _)| FIELDS.contains(&key)) {
            return None;
        }
        let mut own = own.clone();
        for list in ["f", "c"] {
            if own[list].is_object() {
                each_value(&mut own[list], &mut |row| reached.renumber(row));
            }
        }
        if own["m"].is_object() {
            each_value(&mut own["m"], &mut |method| {
                reached.renumber(&mut method["t"])
            });
        }
        classes.push(own);
    }
    let mut functions = Vec::new();
    for own in rows(&facts["functions"]) {
        let mut own = own.clone();
        reached.renumber(&mut own["t"]);
        functions.push(own);
    }
    let mut aliases = Vec::new();
    for own in rows(&facts["aliases"]) {
        let mut own = own.clone();
        reached.renumber(&mut own[1]);
        aliases.push(own);
    }
    let rows = reached.rows()?;
    Some(json!({"classes": classes, "functions": functions, "aliases": aliases, "types": rows}))
}

/// The lines in a face.
pub fn lines(face: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    let mut own = |row: &mut Value| {
        if row["l"].is_array() {
            each(&mut row["l"][0]);
        }
    };
    for class in face["classes"].as_array_mut().into_iter().flatten() {
        own(class);
        if class["m"].is_object() {
            each_value(&mut class["m"], &mut own);
        }
    }
    let functions = face["functions"].as_array_mut();
    functions.into_iter().flatten().for_each(own);
}

/// The last part of a full name. PHP does not look at the case.
fn short(name: &str) -> String {
    let name = name.rsplit(['\\', ':']).next().unwrap_or_default();
    name.trim_start_matches('$').to_lowercase()
}

fn parts(name: &str) -> impl Iterator<Item = &str> {
    name.split(|c: char| !(c.is_alphanumeric() || c == '_'))
}

/// A class has a new meaning. The code of its traits can reach its members, and does not
/// name it.
fn class_names(class: &Value, into: &mut BTreeSet<String>) {
    into.extend(class["n"].as_str().map(short));
    into.extend(rows(&class["u"]).map(|name| short(text(name))));
}

/// Members of a class by name, with the row of their type.
fn members(class: &Value) -> impl Iterator<Item = (&str, &Value)> {
    let of = |list: &str| class[list].as_object().into_iter().flat_map(|m| m.iter());
    let methods = of("m").map(|(name, method)| (name, &method["t"]));
    of("f").chain(of("c")).chain(methods)
}

/// Names of what has another type or is absent in `rest`, which is the same file without
/// some declarations.
pub fn missing(whole: &Value, rest: &Value, into: &mut BTreeSet<String>) -> Option<()> {
    let same = |a: &Value, b: &Value| {
        let of = |facts, row: &Value| {
            let mut reached = Reached::new(facts);
            reached.renumber(&mut row.clone());
            reached.rows()
        };
        Some(of(whole, a)? == of(rest, b)?)
    };
    for class in rows(&whole["classes"]) {
        let mut others = rows(&rest["classes"]);
        let other = others.find(|other| other["n"] == class["n"]);
        let head = ["k", "b", "i", "u", "x", "as", "if"];
        let alike = |other: &&Value| head.iter().all(|key| class[*key] == other[*key]);
        if other.filter(alike).is_none() {
            class_names(class, into);
        }
        for list in ["f", "c", "m"] {
            for (name, row) in class[list].as_object().into_iter().flat_map(|m| m.iter()) {
                let other = other.and_then(|other| other[list].get(name));
                let equal = match other {
                    Some(other) if list == "m" => same(&row["t"], &other["t"])?,
                    Some(other) => same(row, other)?,
                    None => false,
                };
                if !equal {
                    into.insert(short(name));
                }
            }
        }
    }
    for own in rows(&whole["functions"]) {
        let mut others = rows(&rest["functions"]);
        let equal = match others.find(|other| other["n"] == own["n"]) {
            Some(other) => own["if"] == other["if"] && same(&own["t"], &other["t"])?,
            None => false,
        };
        if !equal {
            into.insert(short(text(&own["n"])));
        }
    }
    for own in rows(&whole["aliases"]) {
        let mut others = rows(&rest["aliases"]);
        let equal = match others.find(|other| other[0] == own[0]) {
            Some(other) => same(&own[1], &other[1])?,
            None => false,
        };
        if !equal {
            into.insert(short(text(&own[0])));
        }
    }
    Some(())
}

/// Names in a file whose meaning can follow from these names. `None` if a row is of an
/// unknown kind.
pub fn follow(facts: &Value, names: &BTreeSet<&str>) -> Option<BTreeSet<String>> {
    let names: BTreeSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
    let has = |name: &str| parts(name).any(|part| names.contains(&part.to_lowercase()));
    let named = |value: &Value| value.as_str().is_some_and(has);
    let class = |at: usize| &facts["classes"][at];
    let types = facts["types"].as_array()?;
    let mut hit = Vec::with_capacity(types.len());
    for row in types {
        places(row)?;
        hit.push(match text(&row[0]) {
            "C" | "Q" => named(&row[1]),
            "self" | "static" => named(&class(number(&row[1]))["n"]),
            "parent" => rows(&class(number(&row[1]))["b"]).any(named),
            "P" | "K" | "M" | "SM" => named(&row[2]),
            "F" => named(&row[1]) || named(&row[2]),
            op => unnamed(op).is_some_and(|name| names.contains(name)),
        });
    }
    // Most rows come after those that they need.
    let mut more = true;
    while std::mem::take(&mut more) {
        for (at, row) in types.iter().enumerate() {
            let needs = |place: &usize| {
                let value = &row[*place];
                let known = |at: &Value| hit.get(number(at)).copied().unwrap_or(false);
                match value.as_array() {
                    Some(list) => list.iter().any(known),
                    None => known(value),
                }
            };
            if !hit[at] && places(row)?.iter().any(needs) {
                hit[at] = true;
                more = true;
            }
        }
    }
    let hit = |row: &Value| hit.get(number(row)).copied().unwrap_or(false);
    let mut all = BTreeSet::new();
    for class in rows(&facts["classes"]) {
        let mut heads = ["b", "i", "u"]
            .into_iter()
            .flat_map(|key| rows(&class[key]));
        if named(&class["n"]) || heads.any(named) {
            class_names(class, &mut all);
        }
        let own = members(class).filter(|(_, row)| hit(row));
        all.extend(own.map(|(name, _)| short(name)));
    }
    let own = rows(&facts["functions"]).filter(|own| hit(&own["t"]));
    all.extend(own.map(|own| short(text(&own["n"]))));
    let own = rows(&facts["aliases"]).filter(|own| hit(&own[1]));
    all.extend(own.map(|own| short(text(&own[0]))));
    Some(all)
}

/// The method that code calls with an operation and not by its name.
fn unnamed(operation: &str) -> Option<&'static str> {
    match operation {
        "[]" => Some("offsetget"),
        "E" => Some("getiterator"),
        _ => None,
    }
}

/// Whether the file calls one of these without the name.
pub fn calls_unnamed(facts: &Value, names: &BTreeSet<&str>) -> bool {
    let any = names.contains("offsetget") || names.contains("getiterator");
    let called = |row: &Value| unnamed(text(&row[0])).is_some_and(|name| names.contains(name));
    any && rows(&facts["types"]).any(called)
}
