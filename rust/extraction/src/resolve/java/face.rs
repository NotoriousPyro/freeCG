// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The part of `file["jvm"]` that other files can ask for: what its packages declare and
//! all that this leads to. Entries keep their order, since it decides between equal ones,
//! but get new numbers, so that an edit of other code does not change them.
use super::facts::{Facts, Op, Row};
use crate::value::Value;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
enum Table {
    Rows,
    Scopes,
    Types,
    Members,
}

/// Gives each number that an entry holds to `each` and stores the result.
type Each<'e> = &'e mut dyn FnMut(Table, &mut usize);

fn all(table: Table, list: &mut [usize], each: Each<'_>) {
    list.iter_mut().for_each(|number| each(table, number));
}

/// `None` for a row that no declaration can lead to.
fn row(row: &mut Row, each: Each<'_>) -> Option<()> {
    // How many scopes come first, and where a count is.
    let (scopes, count) = match row.op {
        Op::Unknown | Op::Primitive => (0, None),
        Op::Array
        | Op::Function
        | Op::All
        | Op::Element
        | Op::Component
        | Op::Parameter
        | Op::Receiver
        | Op::Slot
        | Op::Either
        | Op::Operator
        | Op::Class
        | Op::Argument
        | Op::Spread
        | Op::Present
        | Op::Narrow => (0, None),
        Op::Lambda => (0, Some(2)),
        Op::Type
        | Op::Name
        | Op::New
        | Op::Apply
        | Op::This
        | Op::Super
        | Op::Method
        | Op::Object => (1, None),
        Op::Call => (1, Some(3)),
        Op::Captured => (2, None),
        Op::Field | Op::Member => {
            each(Table::Rows, row.at.first_mut()?);
            all(Table::Scopes, &mut row.at[1..], each);
            return Some(());
        }
        Op::Import => return None,
    };
    for (at, number) in row.at.iter_mut().enumerate() {
        match at {
            _ if at < scopes => each(Table::Scopes, number),
            _ if Some(at) == count => {}
            _ => each(Table::Rows, number),
        }
    }
    Some(())
}

/// The same for an entry of any table.
fn entry(facts: &mut Facts, table: Table, at: usize, each: Each<'_>) -> Option<()> {
    match table {
        Table::Rows => row(facts.rows.get_mut(at)?, each)?,
        Table::Scopes => {
            let scope = facts.scopes.get_mut(at)?;
            each(Table::Scopes, &mut scope.parent);
            if scope.owner != 0 {
                scope.owner -= 1;
                each(Table::Types, &mut scope.owner);
                scope.owner += 1;
            }
            for (_, bounds) in &mut scope.generics {
                all(Table::Rows, bounds, each);
            }
            all(Table::Types, &mut scope.types, each);
            all(Table::Members, &mut scope.members, each);
            each(Table::Rows, &mut scope.receiver);
        }
        Table::Types => {
            let ty = facts.types.get_mut(at)?;
            each(Table::Scopes, &mut ty.scope);
            all(Table::Rows, &mut ty.supers, each);
            all(Table::Members, &mut ty.members, each);
            all(Table::Types, &mut ty.types, each);
        }
        Table::Members => {
            let member = facts.members.get_mut(at)?;
            each(Table::Scopes, &mut member.scope);
            let more = member.more.iter_mut().flatten();
            for parameter in member.parameters.iter_mut().chain(more) {
                each(Table::Rows, &mut parameter.ty);
            }
            each(Table::Rows, &mut member.result);
            each(Table::Rows, &mut member.receiver);
        }
    }
    Some(())
}

const TABLES: [Table; 4] = [Table::Rows, Table::Scopes, Table::Types, Table::Members];

fn kept<T>(list: Vec<T>, seen: &BTreeSet<usize>) -> Vec<T> {
    let list = list.into_iter().enumerate();
    let list = list.filter(|(at, _)| seen.contains(at));
    list.map(|(_, entry)| entry).collect()
}

/// What other files see. `None` if this cannot tell.
pub fn face(value: &Value) -> Option<Value> {
    let mut facts = Facts::decode(value);
    let mut seen: [BTreeSet<usize>; 4] = Default::default();
    let mut open = vec![(Table::Rows, 0), (Table::Scopes, 0)];
    let packages = facts.scopes.iter().enumerate();
    let packages = packages.filter(|(_, scope)| scope.package.is_some());
    open.extend(packages.map(|(at, _)| (Table::Scopes, at)));
    // `Index::add` puts it into the package.
    let facades = facts.types.iter().enumerate();
    let facades = facades.filter(|(_, ty)| ty.kind == "facade");
    open.extend(facades.map(|(at, _)| (Table::Types, at)));
    while let Some((table, at)) = open.pop() {
        if seen[table as usize].insert(at) {
            entry(&mut facts, table, at, &mut |table, number| {
                open.push((table, *number));
            })?;
        }
    }
    let lists = seen.each_ref().map(|seen| Vec::from_iter(seen.iter()));
    for table in TABLES {
        for at in &seen[table as usize] {
            entry(&mut facts, table, *at, &mut |table, number| {
                let list = &lists[table as usize];
                *number = list.binary_search(&&*number).expect("it was found before");
            })?;
        }
    }
    let [rows, scopes, types, members] = &seen;
    let facts = Facts {
        rows: kept(facts.rows, rows),
        scopes: kept(facts.scopes, scopes),
        types: kept(facts.types, types),
        members: kept(facts.members, members),
    };
    Some(facts.encode())
}
