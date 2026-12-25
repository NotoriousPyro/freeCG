// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["nominal"]` that other files can ask for: all declarations with the
//! rows that they lead to. The rows get new numbers in the order in which the declarations
//! reach them, so that an edit of other code does not change them.
use super::{number, rows};
use crate::value::{json, Value};
use std::collections::HashMap;

/// Fields of a declaration, see `build`.
const FIELDS: &str = "nklpgbecartsohmfqyzuixvw";

/// Give a row number, or each of a list of them, to `each`.
fn one_or_all(value: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    if value.is_array() {
        let list = value.as_array_mut().into_iter().flatten();
        list.for_each(each);
    } else if !value.is_null() {
        each(value);
    }
}

fn cells(row: &mut Value, places: &[usize], each: &mut dyn FnMut(&mut Value)) {
    for at in places {
        if let Some(value) = row.as_array_mut().and_then(|row| row.get_mut(*at)) {
            one_or_all(value, each);
        }
    }
}

/// Give each row number in a row to `each`. `None` if the row is of an unknown kind.
fn row(own: &mut Value, each: &mut dyn FnMut(&mut Value)) -> Option<()> {
    if own.is_null() {
        return Some(());
    }
    let places: &[usize] = match own[0].as_str()? {
        "N" | "D" | "this" | "base" | "null" => &[],
        "T" | "AT" => &[3],
        "S" => &[2],
        "(" | "?" | "!" | "v" | "#" | "W" | "E" | "I" | "R" | "lit" | "LP" | "X" | "()" | "P"
        | "LB" | "NM" | "M" | "U" => &[1],
        "K" | "=" | "O" | "L" | "A" => &[1, 2],
        "B" => &[2, 3],
        "C" | "V" => &[1, 2, 4, 5],
        _ => return None,
    };
    cells(own, places, each);
    Some(())
}

/// The same for a declaration.
fn def(own: &mut Value, each: &mut dyn FnMut(&mut Value)) -> Option<()> {
    let known = |key: &str| key.len() == 1 && FIELDS.contains(key);
    if !own.as_object()?.iter().all(|(key, _)| known(key)) {
        return None;
    }
    for key in ["b", "e", "r", "t", "w"] {
        if !own[key].is_null() {
            one_or_all(&mut own[key], each);
        }
    }
    for key in ["g", "a"] {
        for item in own[key].as_array_mut().into_iter().flatten() {
            cells(item, &[1], each);
        }
    }
    Some(())
}

/// What other files see, with lines of the file in `defs` (see `lines`).
pub fn face(facts: &Value, language: &str) -> Option<Value> {
    if facts.is_null() {
        return Some(Value::Null);
    }
    let known = ["defs", "rows", "uses"];
    if !facts
        .as_object()?
        .iter()
        .all(|(key, _)| known.contains(&key))
    {
        return None;
    }
    // Row zero stays the first.
    let mut place: HashMap<usize, usize> = HashMap::from([(0, 0)]);
    let mut reached = vec![0];
    let mut renumber = |reached: &mut Vec<usize>, at: &mut Value| {
        let old = number(at);
        let new = *place.entry(old).or_insert(reached.len());
        if new == reached.len() {
            reached.push(old);
        }
        *at = new.into();
    };
    let mut defs = Vec::new();
    for own in rows(&facts["defs"]) {
        let mut own = own.clone();
        def(&mut own, &mut |at| renumber(&mut reached, at))?;
        defs.push(own);
    }
    // They decide what the names in declarations mean.
    let place_in_use = match language {
        "csharp" => Some(2),
        "vbnet" => Some(1),
        _ => None,
    };
    let mut uses = Vec::new();
    for own in rows(&facts["uses"]) {
        let mut own = own.clone();
        cells(&mut own, place_in_use.as_slice(), &mut |at| {
            renumber(&mut reached, at)
        });
        uses.push(own);
    }
    let mut shown: Vec<Value> = Vec::new();
    while let Some(at) = reached.get(shown.len()).copied() {
        let mut own = facts["rows"].as_array()?.get(at)?.clone();
        row(&mut own, &mut |at| renumber(&mut reached, at))?;
        shown.push(own);
    }
    Some(json!({"defs": defs, "rows": shown, "uses": uses}))
}

/// The lines in a face.
pub fn lines(face: &mut Value, each: &mut dyn FnMut(&mut Value)) {
    for def in face["defs"].as_array_mut().into_iter().flatten() {
        if def["l"].is_array() {
            each(&mut def["l"][0]);
        }
    }
}
