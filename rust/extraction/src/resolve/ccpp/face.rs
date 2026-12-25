// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["cc"]` that other files can ask for: macros, the declarations of
//! namespaces and classes, and what they lead to. Scopes and definitions get new numbers in
//! their old order and rows in the order in which definitions reach them, so that an edit
//! of other code does not change them.
use super::{number, rows, text};
use crate::value::{json, Value};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kind {
    Scope,
    Def,
    Row,
}

type Each<'e> = &'e mut dyn FnMut(Kind, &mut Value);

/// Give each number of another entry in this one to `each`. `None` if it has something
/// unknown.
fn visit(kind: Kind, own: &mut Value, each: Each) -> Option<()> {
    let (known, numbers): (&[&str], &[(&str, Kind)]) = match kind {
        Kind::Scope => (
            &[
                "p", "k", "n", "by", "inline", "d", "q", "gen", "use", "with", "short",
            ],
            &[("p", Kind::Scope), ("d", Kind::Def)],
        ),
        Kind::Def => (
            &[
                "n", "k", "s", "o", "l", "t", "ps", "a", "sg", "g", "st", "c", "mu", "ref", "win",
                "ex", "if", "b", "special",
            ],
            &[
                ("s", Kind::Scope),
                ("o", Kind::Scope),
                ("t", Kind::Row),
                ("ps", Kind::Row),
                ("b", Kind::Row),
            ],
        ),
        Kind::Row => return row(own, each),
    };
    let mut keys = own.as_object()?.iter();
    if !keys.all(|(key, _)| known.contains(&key)) {
        return None;
    }
    for (key, kind) in numbers {
        if !own[*key].is_null() {
            one_or_all(&mut own[*key], *kind, each);
        }
    }
    Some(())
}

fn one_or_all(value: &mut Value, kind: Kind, each: Each) {
    match value.as_array_mut() {
        Some(list) => list.iter_mut().for_each(|value| each(kind, value)),
        None => each(kind, value),
    }
}

fn row(own: &mut Value, each: Each) -> Option<()> {
    let operation = own[0].clone();
    let Some(operation) = operation.as_str() else {
        // Row zero.
        return own.is_null().then_some(());
    };
    let (scopes, others): (&[usize], &[usize]) = match operation {
        "X" => (&[], &[]),
        "D" => {
            each(Kind::Def, &mut own[1]);
            (&[], &[])
        }
        "P" | "&" | "C" | "F" | "auto" | "V" | "*" | "R" | "E" | "O" | "=" => (&[], &[1]),
        "[]" | "K" | "?" => (&[], &[1, 2]),
        "T" => (&[1], &[3, 5]),
        "I" => (&[1], &[3]),
        "M" => (&[], &[1, 4]),
        "this" => (&[1], &[]),
        "u" => (&[3], &[1]),
        "b" => (&[4], &[2, 3]),
        "Q" => (&[1], &[3, 4]),
        _ => return None,
    };
    for (places, kind) in [(scopes, Kind::Scope), (others, Kind::Row)] {
        for at in places {
            if let Some(value) = own.as_array_mut()?.get_mut(*at) {
                one_or_all(value, kind, each);
            }
        }
    }
    Some(())
}

/// What other files see, with lines of the file in `defs` (see `lines`).
pub fn face(facts: &Value) -> Option<Value> {
    if facts.is_null() {
        return Some(Value::Null);
    }
    let known = ["macros", "openers", "scopes", "defs", "exprs", "cpp"];
    let mut keys = facts.as_object()?.iter();
    if !keys.all(|(key, _)| known.contains(&key)) {
        return None;
    }
    let list = |kind| match kind {
        Kind::Scope => &facts["scopes"],
        Kind::Def => &facts["defs"],
        Kind::Row => &facts["exprs"],
    };
    let mut inside: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut open = Vec::new();
    for (at, def) in rows(&facts["defs"]).enumerate() {
        inside.entry(number(&def["s"])).or_default().push(at);
        // The definition of a member can be anywhere.
        if !facts["scopes"][number(&def["o"])]["q"].is_null() {
            open.push((Kind::Def, at));
        }
    }
    for (at, scope) in rows(&facts["scopes"]).enumerate() {
        if matches!(text(&scope["k"]), "file" | "ns") {
            open.push((Kind::Scope, at));
        }
    }
    let mut seen = BTreeSet::new();
    while let Some((kind, at)) = open.pop() {
        if seen.insert((kind, at)) {
            let mut own = list(kind).get(at)?.clone();
            visit(kind, &mut own, &mut |kind, at| {
                open.push((kind, number(at)))
            })?;
            if kind == Kind::Scope {
                let defs = inside.get(&at).into_iter().flatten();
                open.extend(defs.map(|def| (Kind::Def, *def)));
            }
        }
    }
    let mut order: HashMap<(Kind, usize), usize> = HashMap::new();
    let mut counts = [0; 2];
    for (kind, at) in seen.iter().filter(|(kind, _)| *kind != Kind::Row) {
        let count = &mut counts[*kind as usize];
        order.insert((*kind, *at), *count);
        *count += 1;
    }
    // Rows by their new number. Row zero stays the first.
    let mut reached = vec![0];
    order.insert((Kind::Row, 0), 0);
    let mut renumber = |reached: &mut Vec<usize>, kind: Kind, at: &mut Value| {
        let old = number(at);
        let new = *order.entry((kind, old)).or_insert(reached.len());
        if kind == Kind::Row && new == reached.len() {
            reached.push(old);
        }
        *at = new.into();
    };
    let mut shown = [vec![], vec![]];
    for (kind, at) in seen.iter().filter(|(kind, _)| *kind != Kind::Row) {
        let mut own = list(*kind)[*at].clone();
        visit(*kind, &mut own, &mut |kind, at| {
            renumber(&mut reached, kind, at);
        })?;
        shown[*kind as usize].push(own);
    }
    let [scopes, defs] = shown;
    let mut exprs: Vec<Value> = Vec::new();
    while let Some(at) = reached.get(exprs.len()).copied() {
        let mut own = facts["exprs"][at].clone();
        visit(Kind::Row, &mut own, &mut |kind, at| {
            renumber(&mut reached, kind, at);
        })?;
        exprs.push(own);
    }
    // A macro can rename to any declared name.
    let names = rows(&facts["defs"]).enumerate();
    let names = names.filter(|(at, _)| !seen.contains(&(Kind::Def, *at)));
    let names: BTreeSet<&str> = names.map(|(_, def)| text(&def["n"])).collect();
    let names: Vec<Value> = names.into_iter().map(Value::from).collect();
    Some(
        json!({"macros": facts["macros"].clone(), "openers": facts["openers"].clone(),
        "cpp": facts["cpp"].clone(), "scopes": scopes, "defs": defs, "exprs": exprs,
        "names": names}),
    )
}

/// The lines in a face.
pub fn lines(face: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    for def in face["defs"].as_array_mut().into_iter().flatten() {
        if def["l"].is_array() {
            each(&mut def["l"][0]);
        }
    }
}
