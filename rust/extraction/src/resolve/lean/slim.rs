// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! A smaller form of the two facts of Lean files that take the most memory in a large
//! project. Only the linker reads it. The stored files keep the plain form.
use super::list;
use crate::value::{json, Value};

/// Bits of the node, the context, the least arguments and the optional ones of a type.
const BITS: [u32; 4] = [24, 20, 9, 10];
/// Earlier contexts to compare with.
const NEAR: usize = 8;

pub fn slim(lean: &mut Value) {
    contexts(&mut lean["contexts"]);
    if let Some(small) = types(&lean["types"]) {
        lean["types"] = small;
    }
}

/// Each context has all that is open there, and most have what one shortly before has, or
/// a little more. They get its number instead, alone or in front of the rest.
fn contexts(contexts: &mut Value) {
    let Some(contexts) = contexts.as_array_mut() else {
        return;
    };
    let mut known: Vec<usize> = Vec::new();
    let mut small = Vec::new();
    for (at, context) in contexts.iter().enumerate() {
        let Some(open) = context[1].as_array().filter(|open| !open.is_empty()) else {
            continue;
        };
        let near = known.iter().rev().take(NEAR).copied();
        let near = near.filter_map(|other| Some((contexts[other][1].as_array()?, other)));
        let longest = near
            .filter(|(own, _)| open.starts_with(own))
            .max_by_key(|(own, _)| own.len());
        let same = longest.and_then(|(own, other)| Some((own.len(), i64::try_from(other).ok()?)));
        match same {
            Some((len, other)) if len == open.len() => {
                small.push((at, Value::Int(other)));
                continue;
            }
            Some((len, other)) => {
                let rest = open[len..].iter().cloned();
                let new = std::iter::once(Value::Int(other)).chain(rest);
                small.push((at, new.collect::<Vec<_>>().into()));
            }
            None => {}
        }
        known.push(at);
    }
    for (at, new) in small {
        contexts[at][1] = new;
    }
}

/// The type of a declaration, as the extractor wrote it.
pub struct Type<'a> {
    pub node: u64,
    /// Arguments that have to be there, and those that can follow.
    pub least: u64,
    pub more: u64,
    pub head: &'a Value,
    pub context: usize,
    pub value: &'a Value,
}

/// Four small numbers of each type in one, and the few values apart. `None` if a number is
/// too large.
fn types(types: &Value) -> Option<Value> {
    let (mut rows, mut heads) = (Vec::new(), Vec::new());
    let (mut at, mut values) = (Vec::new(), Vec::new());
    for (i, own) in types.as_array()?.iter().enumerate() {
        let mut row = 0;
        for (part, bits) in [0, 4, 1, 2].into_iter().zip(BITS) {
            let n = own[part].as_u64().filter(|n| n >> bits == 0)?;
            row = row << bits | n;
        }
        rows.push(Value::Int(i64::try_from(row).ok()?));
        heads.push(own[3].clone());
        if own[5] != Value::Null {
            at.push(Value::Int(i64::try_from(i).ok()?));
            values.push(own[5].clone());
        }
    }
    Some(json!({"rows": rows, "heads": heads, "at": at, "values": values}))
}

pub fn count(types: &Value) -> usize {
    list(types).count().max(list(&types["rows"]).count())
}

/// Type `i` in either form.
pub fn type_at(types: &Value, i: usize) -> Option<Type<'_>> {
    let Some(row) = types["rows"][i].as_u64() else {
        let own = &types[i];
        return Some(Type {
            node: own[0].as_u64()?,
            least: own[1].as_u64()?,
            more: own[2].as_u64()?,
            head: &own[3],
            context: own[4].as_u64()? as usize,
            value: &own[5],
        });
    };
    let mut row = row;
    let mut next = |bits: u32| {
        let n = row & ((1 << bits) - 1);
        row >>= bits;
        n
    };
    let [node, context, least, more] = BITS;
    let more = next(more);
    let least = next(least);
    let context = next(context) as usize;
    let node = next(node);
    let known = types["at"].as_array().unwrap_or_default();
    let place = known.partition_point(|at| at.as_u64() < Some(i as u64));
    let own = known.get(place).and_then(Value::as_u64) == Some(i as u64);
    Some(Type {
        node,
        least,
        more,
        head: &types["heads"][i],
        context,
        value: &types["values"][if own { place } else { usize::MAX }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_forms_of_types_say_the_same() {
        let plain = json!([
            [3, 1, 0, "Nat", 0, null],
            [4, 0, 511, ["List", "Nat", true], 7, "=start"],
            [16_777_215, 511, 1023, "", 1_048_575, ["T", [1, 2]]],
            [9, 0, 0, null, 2, null],
        ]);
        let small = types(&plain).unwrap();
        assert_eq!((count(&plain), count(&small)), (4, 4));
        for i in 0..4 {
            let [a, b] = [&plain, &small].map(|own| {
                let own = type_at(own, i).unwrap();
                let numbers = (own.node, own.least, own.more, own.context);
                (numbers, own.head, own.value)
            });
            assert_eq!(a, b);
            assert_eq!(a.0 .0, plain[i][0].as_u64().unwrap());
        }
        assert!(type_at(&plain, 4).is_none());
        assert!(types(&json!([[1 << 24, 0, 0, "", 0, null]])).is_none());
    }

    #[test]
    fn contexts_name_the_longest_one_before() {
        let clause = |name: &str| json!(["", name, "", []]);
        let [a, b, c] = ["A", "B", "C"].map(clause);
        let mut all = json!([
            ["", []],
            ["", [a]],
            ["", [a, b]],
            ["N", [a]],
            ["", [a, b, c]],
            ["", [c]]
        ]);
        contexts(&mut all);
        let expected = json!([
            ["", []],
            ["", [a]],
            ["", [1, b]],
            ["N", 1],
            ["", [2, c]],
            ["", [c]]
        ]);
        assert_eq!(all, expected);
    }
}
