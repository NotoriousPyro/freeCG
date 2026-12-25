// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["rust"]` that other files can ask for: the declarations of its
//! modules, all impls, and what they lead to. Scopes, definitions and rows get new numbers
//! in their old order, so that an edit of other code does not change them.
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

fn all(list: &mut Value, kind: Kind, each: Each) {
    for item in list.as_array_mut().into_iter().flatten() {
        each(kind, item);
    }
}

fn members(map: &mut Value, each: &mut dyn FnMut(&mut Value)) {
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

fn knows(value: &Value, keys: &[&str]) -> Option<()> {
    let mut own = value.as_object()?.iter();
    own.all(|(key, _)| keys.contains(&key)).then_some(())
}

/// Give each number in an impl to `each`. `None` if it has something unknown.
fn implementation(own: &mut Value, each: Each) -> Option<()> {
    knows(own, &["s", "t", "r", "mut", "fns", "as"])?;
    each(Kind::Scope, &mut own["s"]);
    each(Kind::Row, &mut own["t"]);
    each(Kind::Row, &mut own["r"]);
    all(&mut own["fns"], Kind::Def, each);
    members(&mut own["as"], &mut |row| each(Kind::Row, row));
    Some(())
}

/// The same for a scope, a definition or a row.
fn visit(kind: Kind, own: &mut Value, each: Each) -> Option<()> {
    match kind {
        Kind::Scope => {
            let keys = [
                "p", "m", "gen", "self", "trait", "impl", "use", "glob", "def",
            ];
            knows(own, &keys)?;
            for (key, kind) in [
                ("p", Kind::Scope),
                ("self", Kind::Row),
                ("trait", Kind::Def),
            ] {
                if !own[key].is_null() {
                    each(kind, &mut own[key]);
                }
            }
            for generic in own["gen"].as_array_mut().into_iter().flatten() {
                all(&mut generic[1], Kind::Row, each);
            }
            all(&mut own["def"], Kind::Def, each);
        }
        Kind::Def => {
            let keys = [
                "n", "k", "l", "pub", "s", "a", "r", "self", "mut", "body", "f", "tuple", "v", "t",
                "sup", "fns", "path",
            ];
            knows(own, &keys)?;
            for (key, kind) in [("s", Kind::Scope), ("r", Kind::Row), ("t", Kind::Row)] {
                if !own[key].is_null() {
                    each(kind, &mut own[key]);
                }
            }
            all(&mut own["a"], Kind::Row, each);
            all(&mut own["sup"], Kind::Row, each);
            all(&mut own["fns"], Kind::Def, each);
            members(&mut own["f"], &mut |row| each(Kind::Row, row));
            members(&mut own["v"], &mut |variant| {
                members(&mut variant["f"], &mut |row| each(Kind::Row, row));
            });
        }
        Kind::Row => match own[0].clone().as_str() {
            // Row zero.
            None => own.is_null().then_some(())?,
            Some("T") => {
                each(Kind::Scope, &mut own[1]);
                all(&mut own[3], Kind::Row, each);
            }
            Some("X") => all(&mut own[2], Kind::Row, each),
            Some("(" | "+") => all(&mut own[1], Kind::Row, each),
            Some("K") => {
                all(&mut own[1], Kind::Row, each);
                each(Kind::Row, &mut own[2]);
            }
            Some("Q") => {
                each(Kind::Row, &mut own[1]);
                each(Kind::Row, &mut own[3]);
            }
            _ => return None,
        },
    }
    Some(())
}

/// What other files see, with lines of the file in `defs` (see `lines`).
pub fn face(facts: &Value) -> Option<Value> {
    // A file without nodes has no facts.
    if facts.is_null() {
        return Some(Value::Null);
    }
    knows(facts, &["scopes", "defs", "impls", "exprs"])?;
    let list = |kind| match kind {
        Kind::Scope => &facts["scopes"],
        Kind::Def => &facts["defs"],
        Kind::Row => &facts["exprs"],
    };
    let mut seen = BTreeSet::new();
    let mut open = vec![(Kind::Scope, 0)];
    let mut impls: Vec<Value> = rows(&facts["impls"]).cloned().collect();
    for own in &mut impls {
        implementation(own, &mut |kind, at| open.push((kind, number(at))))?;
    }
    // The file of a module can be named anywhere.
    for (at, scope) in rows(&facts["scopes"]).enumerate() {
        let defs = rows(&scope["def"]).map(|def| &facts["defs"][number(def)]);
        if defs.into_iter().any(|def| def["k"] == "mod") {
            open.push((Kind::Scope, at));
        }
    }
    while let Some((kind, at)) = open.pop() {
        if seen.insert((kind, at)) {
            let mut own = list(kind).get(at)?.clone();
            visit(kind, &mut own, &mut |kind, at| {
                open.push((kind, number(at)))
            })?;
        }
    }
    let mut order: HashMap<(Kind, usize), usize> = HashMap::new();
    let mut counts = [0; 3];
    for (kind, at) in &seen {
        let count = &mut counts[*kind as usize];
        order.insert((*kind, *at), *count);
        *count += 1;
    }
    let mut renumber = |kind: Kind, at: &mut Value| {
        if let Some(new) = order.get(&(kind, number(at))) {
            *at = (*new).into();
        }
    };
    for own in &mut impls {
        implementation(own, &mut renumber)?;
    }
    let mut shown = [vec![], vec![], vec![]];
    for (kind, at) in &seen {
        let mut own = list(*kind)[*at].clone();
        visit(*kind, &mut own, &mut renumber)?;
        shown[*kind as usize].push(own);
    }
    let [scopes, defs, exprs] = shown;
    // Such a path can mean a function of any trait that the file imports.
    let imports: Vec<Value> = match exprs.iter().any(|row| row[0] == "Q") {
        true => rows(&facts["scopes"])
            .map(|scope| {
                let traits = rows(&scope["def"]).map(|def| &facts["defs"][number(def)]);
                let traits = traits.filter(|def| def["k"] == "trait");
                let traits: Vec<Value> = traits.map(|def| text(&def["n"]).into()).collect();
                json!([scope["use"].clone(), scope["glob"].clone(), traits])
            })
            .filter(|own| *own != json!([null, null, []]))
            .collect(),
        false => vec![],
    };
    Some(
        json!({"scopes": scopes, "defs": defs, "impls": impls, "exprs": exprs,
        "imports": imports}),
    )
}

/// The lines in a face.
pub fn lines(face: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    for def in face["defs"].as_array_mut().into_iter().flatten() {
        each(&mut def["l"][0]);
        members(&mut def["v"], &mut |variant| each(&mut variant["l"][0]));
    }
}
