// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["python"]` that other files can ask for: what its module names, its
//! variables and its star imports lead to. Rows and definitions get new numbers in the order
//! in which they are found, so that an edit of other code does not change them.
use crate::value::{json, Map, Value};
use std::collections::HashMap;

#[derive(Default)]
struct Numbers {
    new: HashMap<usize, usize>,
    /// Old numbers in the new order.
    old: Vec<usize>,
}

impl Numbers {
    fn of(&mut self, value: &Value) -> Option<Value> {
        let old = usize::try_from(value.as_u64()?).ok()?;
        let next = self.old.len();
        let new = *self.new.entry(old).or_insert(next);
        if new == next {
            self.old.push(old);
        }
        Some(new.into())
    }
}

#[derive(Default)]
struct Walk {
    rows: Numbers,
    defs: Numbers,
}

impl Walk {
    fn row(&mut self, value: &Value) -> Option<Value> {
        self.rows.of(value)
    }

    fn list(&mut self, value: &Value) -> Option<Value> {
        let list = value.as_array()?.iter().map(|value| self.row(value));
        Some(list.collect::<Option<Vec<_>>>()?.into())
    }

    fn map(
        &mut self,
        value: &Value,
        each: impl Fn(&mut Self, &Value) -> Option<Value>,
    ) -> Option<Value> {
        let map = value.as_object()?.iter();
        let map = map.map(|(key, value)| Some((key.to_owned(), each(self, value)?)));
        Some(map.collect::<Option<Map>>()?.into())
    }

    /// `None` stands for no value.
    fn maybe_def(&mut self, value: &Value) -> Option<Value> {
        match value.is_null() {
            true => Some(Value::Null),
            false => self.defs.of(value),
        }
    }

    /// A row of `Index::compute`. An operation that is not known here gives nothing.
    fn expression(&mut self, row: &Value) -> Option<Value> {
        let op = row[0].as_str()?;
        let mut new = row.as_array()?.to_vec();
        // Where the numbers of rows are.
        let rows: &[usize] = match op {
            "0" | "G" | "M" | "constant" => &[],
            "A" | "E" | "I" | "X" | "W" | "aw" | "a" | "/" | "Y" | "S" | "C" => &[1],
            "=" | "|" | "K" | "is" | "not" => &[1, 2],
            "O" => &[1, 3],
            "V" | "super" => &[2],
            "L" | "D" | "P" => &[],
            "U" => {
                for value in &mut new[1..] {
                    *value = self.row(value)?;
                }
                return Some(new.into());
            }
            _ => return None,
        };
        for at in rows {
            *new.get_mut(*at)? = self.row(&row[*at])?;
        }
        match op {
            "S" | "L" => new[2] = self.list(&row[2])?,
            "C" => {
                new[2] = self.list(&row[2])?;
                new[3] = self.map(&row[3], Self::row)?;
            }
            "super" => {
                new[1] = self.maybe_def(&row[1])?;
                new[3] = self.list(&row[3])?;
            }
            "D" | "P" => new[1] = self.defs.of(&row[1])?,
            // Its place only tells it from others of that name.
            "V" => drop(new.pop()),
            _ => {}
        }
        Some(new.into())
    }

    fn definition(&mut self, def: &Value) -> Option<Value> {
        let class = def["k"] == "c";
        let mut new = Map::new();
        for (key, value) in def.as_object()? {
            let value = match key.as_ref() {
                "k" | "n" | "l" | "prop" | "async" | "over" => value.clone(),
                "m" if !class => value.clone(),
                "m" | "a" => self.map(value, Self::row)?,
                "i" => self.map(value, Self::list)?,
                "r" | "meta" => self.row(value)?,
                "v" | "d" | "o" | "y" | "g" | "b" => self.list(value)?,
                "c" => self.maybe_def(value)?,
                "ov" => {
                    let list = value.as_array()?.iter().map(|value| self.defs.of(value));
                    list.collect::<Option<Vec<_>>>()?.into()
                }
                "p" => {
                    let list = value.as_array()?.iter().map(|parameter| {
                        let mut new = parameter.as_array()?.to_vec();
                        new[1] = self.row(&parameter[1])?;
                        if !parameter[2].is_null() {
                            new[2] = self.row(&parameter[2])?;
                        }
                        Some(Value::from(new))
                    });
                    list.collect::<Option<Vec<_>>>()?.into()
                }
                _ => return None,
            };
            new.insert(key.to_owned(), value);
        }
        Some(new.into())
    }
}

/// What other files see, with the lines of definitions under `l`.
pub fn face(facts: &Value) -> Option<Value> {
    let (rows, defs) = (facts["rows"].as_array()?, facts["defs"].as_array()?);
    let mut walk = Walk::default();
    // Row zero is unknown everywhere.
    walk.row(&0.into())?;
    // A name means the first variable that has it.
    for at in (0..defs.len()).filter(|at| defs[*at]["k"] == "v") {
        walk.defs.of(&at.into())?;
    }
    let names = walk.map(&facts["names"], Walk::list)?;
    let (mut new_rows, mut new_defs) = (Vec::new(), Vec::new());
    loop {
        if let Some(old) = walk.rows.old.get(new_rows.len()).copied() {
            let row = rows.get(old)?;
            new_rows.push(match old {
                0 => row.clone(),
                _ => walk.expression(row)?,
            });
        } else if let Some(old) = walk.defs.old.get(new_defs.len()).copied() {
            new_defs.push(walk.definition(defs.get(old)?)?);
        } else {
            break;
        }
    }
    let known = ["rows", "defs", "names", "stars", "all"];
    let mut keys = facts.as_object()?.iter().map(|(key, _)| key);
    keys.all(|key| known.contains(&key.as_ref())).then(|| {
        json!({"names": names, "rows": new_rows, "defs": new_defs, "all": facts["all"].clone(),
            "stars": facts["stars"].clone()})
    })
}
