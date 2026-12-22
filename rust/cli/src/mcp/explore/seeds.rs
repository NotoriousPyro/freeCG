// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Definitions of the symbols a query names. Text ranking alone can drop them.
use super::{
    super::tools::Outcome,
    graph::{callable, Graph, Node, Subgraph},
    text::{regex, spelled, tokens},
};
use freecg_contracts::Direction::Incoming;
use freecg_overlay::catalog::Topic;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

/// The least score of a file where an English word can mean a symbol.
pub const ON_TOPIC: f64 = 0.5;

/// Whether a word is more than an English word.
pub fn precise(token: &str) -> bool {
    spelled(token) || token.starts_with(|c: char| c.is_ascii_uppercase())
}

fn defines(n: &Node) -> bool {
    matches!(
        n.kind.as_str(),
        "class" | "struct" | "interface" | "trait" | "protocol" | "enum" | "type_alias"
    )
}

#[derive(Default)]
pub struct Seeds {
    pub all: HashSet<String>,
    /// Those whose file sorts first, in query order. A minor namesake is a
    /// seed but does not get this rank.
    pub first: Vec<String>,
    /// Files that define a type which the query names.
    pub types: HashSet<String>,
}

fn length(n: &Node) -> u32 {
    n.detail.end_line.saturating_sub(n.line)
}

/// Callables whose name has a field name inside it, such as `getProfileInfo`
/// for `profileInfo`.
fn around(g: &Graph, token: &str) -> Outcome<Vec<Node>> {
    const KINDS: &[&str] = &["function", "method", "component"];
    let lower = token.to_ascii_lowercase();
    let found = (g.catalog).infixes(&[token.to_owned()], &[KINDS], 60, g.cancel)?;
    let mut nodes: Vec<_> = (found.into_iter().flat_map(|rows| rows.anywhere))
        .filter(|n| !test_path(&n.file) && !g.last(&n.file))
        .filter(|n| match n.name.to_ascii_lowercase().find(&lower) {
            Some(0) => n.name.len() > token.len(),
            Some(i) => n.name.as_bytes()[i].is_ascii_uppercase(),
            None => false,
        })
        .collect();
    nodes.sort_by_key(|n| super::super::tools::units(&n.name));
    nodes.truncate(3);
    Ok(nodes.into_iter().map(|n| g.adopt(n)).collect())
}

fn test_path(path: &str) -> bool {
    regex!(concat!(
        r"(?i-u:(^|/)(tests?|specs?|__tests__|testdata|mocks?|fixtures?)/",
        r"|\.(test|spec)\.[a-z]+$)"
    ))
    .is_match(path)
}

pub fn seed(g: &Graph, query: &str, topic: Option<&Topic>, graph: &mut Subgraph) -> Outcome<Seeds> {
    let mut out = Seeds::default();
    let tokens = tokens(query);
    // A type in the query tells which of many overloads is meant.
    let types: Vec<String> = tokens
        .iter()
        .filter(|t| regex!(r"^[A-Z][A-Za-z0-9]{3,}").is_match(t) && !g.catalog.is_project(t))
        .map(|t| t.to_lowercase())
        .collect();
    let mut words: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    words.sort();
    words.dedup();
    for token in &tokens {
        let qualified = token.contains(['.', '/']) || token.contains("::");
        let mut found = if qualified {
            g.definitions(token)?.to_vec()
        } else {
            g.named(token)?
        };
        found.retain(|n| !test_path(&n.file));
        let shapes: Vec<Node> = found.iter().filter(|n| defines(n)).cloned().collect();
        found.retain(|n| callable(&n.kind));
        // Many namesakes would mean nothing.
        if topic.is_some() && precise(token) && found.is_empty() && shapes.len() <= 3 {
            for n in shapes {
                graph.nodes.insert(&n);
                out.all.insert(n.id.clone());
                out.types.insert(n.file.clone());
            }
        }
        let on_topic = |n: &Node| topic.is_some_and(|t| t.score(&n.file) >= ON_TOPIC);
        found.sort_by_key(|n| {
            let length = length(n);
            (Reverse(on_topic(n)), Reverse(length > 1), Reverse(length))
        });
        let camel = regex!("[a-z][A-Z]").is_match(token);
        if found.is_empty() && !qualified && camel {
            found = around(g, token)?;
        }
        let precise = precise(token) || token.contains('/');
        if !precise && topic.is_some() {
            found.retain(on_topic);
        } else if !precise && !found.is_empty() {
            // A plain English word counts only where the file also defines
            // another word of the query.
            let files: HashSet<&str> = found.iter().map(|n| n.file.as_str()).collect();
            let files: Vec<&str> = files.into_iter().collect();
            let lower = token.to_lowercase();
            let shared: HashSet<String> = (g.catalog.definers(&files, &words)?.into_iter())
                .filter(|(_, name)| *name != lower)
                .map(|(file, _)| file)
                .collect();
            found.retain(|n| shared.contains(&n.file));
        }
        let first: Vec<Node> = if found.len() <= 3 {
            g.warm(found.iter().map(|n| n.id.as_str()), Incoming)?;
            let mut counts: HashMap<&str, usize> = HashMap::new();
            for n in &found {
                counts.insert(&n.id, g.calls(&n.id, Incoming)?.len());
            }
            let most = counts.values().copied().max().unwrap_or(0).max(1) as f64;
            found
                .iter()
                .enumerate()
                .filter(|(i, n)| *i == 0 || counts[n.id.as_str()] as f64 >= most * 0.25)
                .map(|(_, n)| n.clone())
                .collect()
        } else {
            let meant: Vec<Node> = found
                .iter()
                .filter(|n| {
                    let (file, name) = (
                        n.file.to_lowercase(),
                        n.detail.qualified_name.to_lowercase(),
                    );
                    types.iter().any(|t| file.contains(t) || name.contains(t))
                })
                .take(4)
                .cloned()
                .collect();
            if meant.is_empty() {
                found.truncate(1);
            } else {
                found = meant;
            }
            found.clone()
        };
        for n in &found {
            graph.nodes.insert(n);
            out.all.insert(n.id.clone());
        }
        // The topic orders files better than an English word does.
        for n in first.into_iter().filter(|_| precise || topic.is_none()) {
            if !out.first.contains(&n.id) {
                out.first.push(n.id.clone());
            }
        }
    }
    Ok(out)
}
