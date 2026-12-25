// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["go"]` that other files can ask for: its package-level declarations
//! and all that they lead to. Rows get new numbers in their old order, so that an edit of
//! other code does not change them. Imports are compared apart, since a file alone does
//! not tell their names.
use super::{modules::path_name, number, rows, text};
use crate::value::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

fn members_of(map: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    let Some(map) = map.as_object_mut() else {
        return;
    };
    let names: Vec<String> = map.iter().map(|(name, _)| name.to_owned()).collect();
    for name in names {
        if let Some(member) = map.get_mut(&name) {
            each(member);
        }
    }
}

/// Give each number of a row in a value to `each`. `None` for an unknown operation.
fn row(row: &mut Value, each: &mut dyn FnMut(&mut Value)) -> Option<()> {
    let op = row[0].clone();
    let Some(op) = op.as_str() else {
        // Row zero.
        return row.is_null().then_some(());
    };
    let (one, lists): (&[usize], &[usize]) = match op {
        "N" | "B" => (&[], &[]),
        "S" | "V" | "=" | "L" | "key" | "each" | "<-" | "#" | "[]" | "chan" => (&[1], &[]),
        "map" => (&[1, 2], &[]),
        "I" | "C" => (&[1], &[2]),
        "fn" => (&[], &[1, 2]),
        "P" => {
            // Its place only tells it from others of that name.
            row[2] = Value::Null;
            (&[3], &[])
        }
        "if" => (&[], &[2]),
        "st" => (&[], &[]),
        _ => return None,
    };
    let members = op == "if";
    if matches!(op, "if" | "st") {
        members_of(&mut row[1], &mut |member| {
            each(if members { &mut member[2] } else { member })
        });
    }
    if op == "st" {
        for embedded in row[2].as_array_mut()? {
            each(&mut embedded[1]);
        }
    }
    one.iter().for_each(|at| each(&mut row[*at]));
    for at in lists {
        row[*at].as_array_mut()?.iter_mut().for_each(&mut *each);
    }
    Some(())
}

fn def(def: &mut Value, each: &mut dyn FnMut(&mut Value)) -> Option<()> {
    let known = |key: &str| matches!(key, "k" | "n" | "l" | "r" | "g" | "on" | "alias");
    if !def.as_object()?.iter().all(|(key, _)| known(key)) {
        return None;
    }
    each(&mut def["r"]);
    if let Some(generics) = def["g"].as_array_mut() {
        generics.iter_mut().for_each(each);
    }
    Some(())
}

/// What other files see, with lines of the file in `defs` and `rows` (see `places`).
pub fn face(facts: &Value) -> Option<Value> {
    let known = ["package", "build", "imports", "defs", "rows", "bound"];
    if !facts
        .as_object()?
        .iter()
        .all(|(key, _)| known.contains(&key))
    {
        return None;
    }
    // Nothing can name the others.
    let named = |def: &&Value| def["on"].is_string() || !matches!(text(&def["n"]), "init" | "_");
    let mut defs: Vec<Value> = rows(&facts["defs"]).filter(named).cloned().collect();
    let mut seen = BTreeSet::new();
    let mut open = vec![0];
    for own in &mut defs {
        def(own, &mut |value| open.push(number(value)))?;
    }
    while let Some(at) = open.pop() {
        if seen.insert(at) {
            let mut own = facts["rows"].get(at)?.clone();
            row(&mut own, &mut |value| open.push(number(value)))?;
        }
    }
    let order: HashMap<usize, usize> = seen.iter().enumerate().map(|(i, at)| (*at, i)).collect();
    let mut renumber = |value: &mut Value| {
        if let Some(new) = order.get(&number(value)) {
            *value = (*new).into();
        }
    };
    for own in &mut defs {
        def(own, &mut renumber)?;
    }
    let mut shown = Vec::new();
    for at in &seen {
        let mut own = facts["rows"][*at].clone();
        row(&mut own, &mut renumber)?;
        shown.push(own);
    }
    Some(
        json!({"package": facts["package"].clone(), "build": facts["build"].clone(),
        "defs": defs, "rows": shown}),
    )
}

/// The lines in a face.
pub fn lines(face: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    for def in face["defs"].as_array_mut().into_iter().flatten() {
        each(&mut def["l"][0]);
    }
    for row in face["rows"].as_array_mut().into_iter().flatten() {
        if row[0] == "if" {
            members_of(&mut row[1], &mut |member| each(&mut member[0]));
        }
    }
}

/// Whether the names that other files can reach stand for the same imports in two versions
/// of a file. `names` has those of all paths that the project imported before.
pub fn same_imports(old: &Value, new: &Value, names: &HashMap<String, String>) -> bool {
    if old["imports"] == new["imports"] {
        return true;
    }
    let Some(face) = face(new) else { return false };
    let used = rows(&face["rows"]).filter(|row| row[0] == "N");
    let used: HashSet<&str> = used.map(|row| text(&row[1])).collect();
    let seen = |facts: &Value| {
        let (mut found, mut dots) = (HashMap::new(), Vec::new());
        for import in rows(&facts["imports"]) {
            let (name, path) = (text(&import[0]), text(&import[1]));
            let name = match name {
                "_" => continue,
                "." => {
                    dots.push(path.to_owned());
                    continue;
                }
                "" => match path_name(path) {
                    Some(name) => name,
                    None => names.get(path)?,
                },
                name => name,
            };
            if used.contains(name) {
                found.insert(name.to_owned(), path.to_owned());
            }
        }
        Some((found, dots))
    };
    seen(old).is_some_and(|old| seen(new) == Some(old))
}
