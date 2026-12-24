// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Version catalogs, `gradle.properties` and the files that name the class of a plugin.
//!
//! `file["gradle"]` keeps for a catalog
//! - `aliases`: the sort (`library`, `version`, `plugin`, `bundle`), the alias with dots, the node
//! - `inside`: the node, the sort and the alias that it uses, line and column
//!
//! and for properties `properties`: the name and the node. For `META-INF/gradle-plugins` it has
//! `classes`: the ID of the plugin and its class.

use super::tokens::{self, Kind, Syntax, Token};
use super::Facts;
use crate::sheet::Sheet;
use crate::value::json;

/// An alias as build scripts write it.
fn dotted(alias: &str) -> String {
    alias.replace(['-', '_'], ".")
}

pub(super) fn read(sheet: &mut Sheet, facts: &mut Facts) {
    let source = sheet.source;
    let tokens = tokens::read(source, Syntax::Toml);
    let catalog = sheet.path.rsplit('/').next().unwrap_or_default();
    let catalog = catalog.split('.').next().unwrap_or_default().to_owned();
    let text = |t: &Token| match t.kind {
        Kind::Text(from, to, _) => &source[from..to],
        _ => &source[t.start..t.end],
    };
    let mut section = Vec::new();
    // An alias can have an own table, or several keys with dots.
    let mut last: Option<(String, usize)> = None;
    let mut at = 0;
    while at < tokens.len() {
        let token = tokens[at];
        if token.kind == Kind::Line {
            at += 1;
            continue;
        }
        if token.kind == Kind::Open(b'[') {
            let end = token.pair.min(tokens.len());
            let names = tokens[at + 1..end]
                .iter()
                .filter(|t| t.kind != Kind::Sign(b'.'));
            section = names.map(text).collect();
            last = None;
            at = end + 1;
            continue;
        }
        // `key.key = value`, where the value ends with the line outside of brackets.
        let mut keys = section.clone();
        while at < tokens.len() && !matches!(tokens[at].kind, Kind::Line | Kind::Sign(b'=')) {
            if tokens[at].kind != Kind::Sign(b'.') {
                keys.push(text(&tokens[at]));
            }
            at += 1;
        }
        let from = (at + 1).min(tokens.len());
        while at < tokens.len() && tokens[at].kind != Kind::Line {
            at = match tokens[at].kind {
                Kind::Open(_) => tokens[at].pair.max(at) + 1,
                _ => at + 1,
            };
        }
        let value = &tokens[from.min(at.min(tokens.len()))..at.min(tokens.len())];
        let (Some(part), Some(alias)) = (keys.first(), keys.get(1)) else {
            continue;
        };
        let (sort, group) = match *part {
            "libraries" => ("library", ""),
            "versions" => ("version", "versions."),
            "plugins" => ("plugin", "plugins."),
            "bundles" => ("bundle", "bundles."),
            _ => continue,
        };
        let end = value.last().map_or(token.end, |t| t.end);
        let alias = (*alias).to_owned();
        let node = match &last {
            Some((known, node)) if *known == format!("{sort} {alias}") => {
                sheet.end(*node, end);
                *node
            }
            _ => {
                let dots = dotted(&alias);
                let qualified = format!("{catalog}.{group}{dots}");
                let node = sheet.declare(0, "constant", &alias, &qualified, token.start..end);
                sheet.signature(node, &source[token.start..end]);
                let place = facts.node(node);
                facts.add("aliases", json!([sort, dots, place]));
                last = Some((format!("{sort} {alias}"), node));
                node
            }
        };
        let place = facts.node(node);
        let mut inside = |sort: &str, t: &Token| {
            let (line, column) = sheet.place(t.start);
            facts.add(
                "inside",
                json!([place, sort, dotted(text(t)), line, column]),
            );
        };
        if sort == "bundle" {
            for t in value.iter().filter(|t| matches!(t.kind, Kind::Text(..))) {
                inside("library", t);
            }
            continue;
        }
        // `version.ref = "a"`, `version = { ref = "a" }` and the same as keys of a table.
        let written = |t: &Token| matches!(t.kind, Kind::Text(..));
        if keys.ends_with(&["version", "ref"]) {
            value
                .iter()
                .filter(|t| written(t))
                .for_each(|t| inside("version", t));
        }
        for (i, t) in value.iter().enumerate() {
            let next = |n: usize| value.get(i + n);
            if t.kind == Kind::Word
                && text(t) == "ref"
                && next(1).is_some_and(|n| n.kind == Kind::Sign(b'='))
            {
                next(2)
                    .filter(|n| written(n))
                    .into_iter()
                    .for_each(|n| inside("version", n));
            }
        }
    }
}

/// The lines of a file of properties: where a line starts, its key and its value.
fn lines(source: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    let mut at = 0;
    let mut goes_on = false;
    source.split_inclusive('\n').filter_map(move |line| {
        let start = at + line.len() - line.trim_start().len();
        at += line.len();
        let text = line.trim();
        let part = std::mem::replace(&mut goes_on, text.ends_with('\\'));
        if part || text.is_empty() || text.starts_with(['#', '!']) {
            goes_on &= part;
            return None;
        }
        let end = text.find(['=', ':', ' ', '\t'])?;
        let value = text[end..].trim_start().trim_start_matches(['=', ':']);
        Some((start, &text[..end], value.trim_start()))
    })
}

pub(super) fn properties(sheet: &mut Sheet, facts: &mut Facts) {
    for (at, key, _) in lines(sheet.source) {
        let node = sheet.declare(0, "property", key, key, at..at + key.len());
        let node = facts.node(node);
        facts.add("properties", json!([key, node]));
    }
}

pub(super) fn plugin(sheet: &mut Sheet, facts: &mut Facts) {
    let name = sheet.path.rsplit('/').next().unwrap_or_default();
    let id = name.strip_suffix(".properties").unwrap_or(name);
    for (_, key, value) in lines(sheet.source) {
        if key == "implementation-class" {
            facts.add("classes", json!([id, value]));
        }
    }
}
