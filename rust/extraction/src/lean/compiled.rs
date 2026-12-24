// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What the compiler found: the `.ilean` file that Lean writes next to each module it
//! builds. It names every constant that a name in the source means, with its place.
//!
//! This turns the uses in it into sites of `file["uses"]` with the full name of the target
//! and its module. The linker looks that name up as any other, so a target that was edited
//! or moved is still found, and one that is gone is left out. A name that the compiler
//! resolved is not looked up in our own way as well.

use super::lexer::{self, Kind, Token};
use crate::resolve::Uses;
use crate::value::Value;
use serde::de::{Deserialize, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::collections::BTreeMap;
use std::fmt;

/// Format versions of Lean 4.31 to 4.38. Another one is not read.
const VERSIONS: [u32; 2] = [5, 6];

/// First and last place, from row 0, in UTF-16 units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Range {
    row: u32,
    column: u32,
    last: u32,
    end: u32,
}

impl<'de> Deserialize<'de> for Range {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = Range;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a place")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Range, A::Error> {
                let mut own = [0; 4];
                for part in &mut own {
                    let missing = || serde::de::Error::custom("a short place");
                    *part = seq.next_element()?.ok_or_else(missing)?;
                }
                // The declaration around it.
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                let [row, column, last, end] = own;
                Ok(Range {
                    row,
                    column,
                    last,
                    end,
                })
            }
        }
        input.deserialize_seq(Read)
    }
}

#[derive(serde::Deserialize)]
struct Found {
    #[serde(default)]
    definition: Option<Range>,
    usages: Vec<Range>,
}

/// Module and name of a constant. `None` for a variable.
type Constant = Option<(String, String)>;

struct References(Vec<(Constant, Found)>);

impl<'de> Deserialize<'de> for References {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Named {
            m: String,
            n: String,
        }
        #[derive(serde::Deserialize)]
        struct Key {
            c: Option<Named>,
        }
        struct Read;
        impl<'de> Visitor<'de> for Read {
            type Value = References;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("references")
            }
            /// Version 6: keys and values take turns.
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<References, A::Error> {
                let mut out = Vec::new();
                while let Some((kind, m, n)) = seq.next_element::<(u32, String, String)>()? {
                    let missing = || serde::de::Error::custom("a name without places");
                    let found = seq.next_element()?.ok_or_else(missing)?;
                    out.push(((kind == 0).then_some((m, n)), found));
                }
                Ok(References(out))
            }
            /// Version 5: the keys are JSON in a string.
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<References, A::Error> {
                let mut out = Vec::new();
                while let Some((key, found)) = map.next_entry::<String, Found>()? {
                    let key: Key = serde_json::from_str(&key).map_err(serde::de::Error::custom)?;
                    out.push((key.c.map(|c| (c.m, c.n)), found));
                }
                Ok(References(out))
            }
        }
        input.deserialize_any(Read)
    }
}

#[derive(serde::Deserialize)]
struct Ilean {
    version: u32,
    module: String,
    references: References,
}

/// Row and column, both from 0.
type Place = (u32, u32);

/// Finds places in a source.
struct Lines<'a>(Vec<&'a str>);

impl<'a> Lines<'a> {
    fn new(source: &'a str) -> Self {
        Self(source.split('\n').collect())
    }

    /// The bytes of a place on its line. `None` if there is no such place.
    fn cut(&self, at: Range) -> Option<(&'a str, usize, usize)> {
        let line = *self.0.get(at.row as usize)?;
        let byte = |column: u32| {
            let column = column as usize;
            if line.is_ascii() {
                return (column <= line.len()).then_some(column);
            }
            let mut units = 0;
            for (byte, c) in line.char_indices() {
                if units >= column {
                    return (units == column).then_some(byte);
                }
                units += c.len_utf16();
            }
            (units == column).then_some(line.len())
        };
        let (from, to) = (byte(at.column)?, byte(at.end)?);
        (at.row == at.last && from < to).then_some((line, from, to))
    }
}

/// The last part of a name and where it starts.
fn last_part(name: &str) -> (usize, &str) {
    let mut quoted = false;
    let mut start = 0;
    for (at, c) in name.char_indices() {
        match c {
            '«' => quoted = true,
            '»' => quoted = false,
            '.' if !quoted => start = at + 1,
            _ => {}
        }
    }
    (start, &name[start..])
}

/// The name in the source: `x` of `_private.A.B.0.x` and `x._@.A.B.123._hygCtx._hyg.4`.
fn written(name: &str) -> String {
    let name = match name.strip_prefix("_private.") {
        Some(rest) => rest.split_once(".0.").map_or(rest, |(_, name)| name),
        None => name,
    };
    super::plain(name.split("._@").next().unwrap_or(name))
}

/// Whether each place still holds a whole name, and the places of a variable the same one.
/// For a build that does not record which source it read.
fn holds(ilean: &Ilean, lines: &Lines) -> bool {
    let whole = |at: Range| {
        if at.row != at.last {
            return (at.last as usize) < lines.0.len();
        }
        let Some((line, from, to)) = lines.cut(at) else {
            return false;
        };
        let text = &line[from..to];
        let before = line[..from].chars().next_back();
        let joined = |c: char| c.is_ascii_alphanumeric() || c == '\'';
        let starts = text.starts_with(lexer::letter) && before.is_some_and(joined);
        // `n !` is notation and can stand before a name.
        let ends = !text.contains(' ') && text.ends_with(lexer::rest);
        !starts && !(ends && line[to..].starts_with(lexer::rest))
    };
    ilean.references.0.iter().all(|(constant, found)| {
        let mut all = found.usages.iter().chain(&found.definition).copied();
        if constant.is_some() {
            return all.all(whole);
        }
        let text = |at| lines.cut(at).map(|(line, from, to)| &line[from..to]);
        let first = all.next().and_then(text);
        first.is_none() || all.all(|at| text(at) == first)
    })
}

/// Modules that come with the compiler.
fn own_library(module: &str) -> bool {
    matches!(
        module.split('.').next(),
        Some("Init" | "Std" | "Lean" | "Lake")
    )
}

/// A declaration with a value: its start and end, and the start of the value.
type Valued = (Place, Place, Place);

fn values(file: &Value, tokens: &[Token]) -> Vec<Valued> {
    let pairs = super::terms::pairs(tokens);
    let place = |row: &Value, column: &Value| {
        let row = u32::try_from(row.as_u64()?).ok()?.checked_sub(1)?;
        Some((row, u32::try_from(column.as_u64()?).ok()?))
    };
    let mut out = Vec::new();
    for node in file["nodes"].as_array().into_iter().flatten() {
        if node["kind"] != "function" && node["kind"] != "field" {
            continue;
        }
        let start = place(&node["startLine"], &node["startColumn"]);
        let end = place(&node["endLine"], &node["endColumn"]);
        let Some((start, end)) = start.zip(end) else {
            continue;
        };
        let own = |t: &Token| (t.row as u32, t.column as u32);
        let mut at = tokens.partition_point(|t| own(t) < start);
        while let Some(token) = tokens.get(at).filter(|t| own(t) < end) {
            if matches!(token.text, ":=" | "|" | "where") {
                out.push((start, end, own(token)));
                break;
            }
            at = pairs[at].max(at) + 1;
        }
    }
    out
}

/// Whether the source has the name of a constant, its module and the name.
type Meaning<'a> = (bool, &'a str, &'a str);

/// Add the uses of an `.ilean` file to those of a Lean file. With `check` nothing says that
/// the compiler read this source, so the places have to show it. False if they do not or
/// if the file cannot be read. Then nothing changes.
pub fn add(file: &mut Value, source: &str, ilean: &[u8], check: bool) -> bool {
    let Ok(ilean) = serde_json::from_slice::<Ilean>(ilean) else {
        return false;
    };
    let lines = Lines::new(source);
    if !VERSIONS.contains(&ilean.version)
        || file["lean"].is_null()
        || check && !holds(&ilean, &lines)
    {
        return false;
    }
    let tokens: Vec<_> = lexer::tokens(source);
    // Constants by the place of the last part of the name.
    let mut places: BTreeMap<Place, Vec<Meaning>> = BTreeMap::new();
    for (constant, found) in &ilean.references.0 {
        let Some((module, name)) = constant else {
            continue;
        };
        let own = written(name);
        let own = last_part(&own).1;
        for at in &found.usages {
            let Some((line, from, to)) = lines.cut(*at) else {
                continue;
            };
            // `List.{u}`
            let text = line[from..to].split(".{").next().unwrap_or_default();
            let (skipped, last) = last_part(text);
            let same = last.trim_matches(['«', '»']) == own;
            if check && !same {
                continue;
            }
            let ahead = text[..skipped].encode_utf16().count() as u32;
            let known = places.entry((at.row, at.column + ahead)).or_default();
            known.push((same, module, name));
        }
    }
    let position = |t: &Token| (t.row as u32, t.column as u32);
    // The token at a place. There is none in a comment.
    let token = |place: Place| {
        let at = tokens.partition_point(|t| position(t) <= place);
        let token = &tokens[at.checked_sub(1)?];
        let end = token.column + token.text.encode_utf16().count();
        let within = token.row as u32 == place.0 && place.1 < end as u32;
        (token.kind != Kind::Doc && (within || token.text.contains('\n'))).then_some(end as u32)
    };
    places.retain(|place, _| token(*place).is_some());

    let values = values(file, &tokens);
    let mut uses = Uses::new(file);
    for ((row, column), all) in &places {
        let named = all.iter().any(|own| own.0);
        let mut all: Vec<_> = all.iter().filter(|own| own.0 == named).collect();
        all.sort_unstable();
        all.dedup();
        // One place can have several, if the compiler tried more than one meaning.
        let [(_, module, name)] = all[..] else {
            continue;
        };
        if own_library(module) && !own_library(&ilean.module) {
            continue;
        }
        let place = (*row, *column);
        let after = |own: &&Valued| own.0 <= place && place < own.1;
        // The innermost one starts last.
        let value = values.iter().filter(after).max_by_key(|own| own.0);
        let kind = match value {
            Some((.., from)) if *from <= place => "calls",
            _ => "references",
        };
        let facts = [("module", Value::from(*module))];
        let place = (u64::from(*row) + 1, u64::from(*column));
        uses.add(kind, &written(name), &facts, place);
    }

    // Ours only stay where the compiler named nothing.
    let covered = |name: &str, row: u32, column: u32| {
        let end = column + name.encode_utf16().count().max(1) as u32;
        let end = token((row, column)).map_or(end, |last| end.min(last.max(column + 1)));
        places.range((row, column)..(row, end)).next().is_some()
    };
    let mut kept = Vec::new();
    if let Some(all) = file["uses"].as_array_mut() {
        for mut site in std::mem::take(all) {
            let name = site["referenceName"].as_str().unwrap_or_default();
            let at: Vec<Value> = site["at"]
                .as_array()
                .map(<[Value]>::to_vec)
                .unwrap_or_default();
            let mut open: Vec<Value> = Vec::new();
            let mut source = None;
            let mut rest = at.iter();
            while let Some(part) = rest.next() {
                if part.is_string() {
                    source = Some(part);
                    continue;
                }
                let Some(column) = rest.next() else { break };
                let place = |v: &Value| v.as_u64().unwrap_or_default() as u32;
                if covered(name, place(part).saturating_sub(1), place(column)) {
                    continue;
                }
                open.extend(source.take().cloned());
                open.extend([part.clone(), column.clone()]);
            }
            if !open.is_empty() {
                if open.len() != at.len() {
                    site["fromNodeId"] = open[0].clone();
                    site["line"] = open[1].clone();
                    site["column"] = open[2].clone();
                    site["at"] = open.into();
                }
                kept.push(site);
            }
        }
    }
    uses.finish(file);
    if !kept.is_empty() {
        match file["uses"].as_array_mut() {
            Some(all) => all.extend(kept),
            None => file["uses"] = kept.into(),
        }
    }
    true
}
