// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files answer the query, best first.
use super::{
    super::{
        symbols::generated,
        tools::{config, Outcome},
    },
    graph::{callable, Graph, Link, Node, Nodes, Subgraph},
    seeds::Seeds,
    text::{regex, sort, space},
};
use freecg_contracts::Direction::Outgoing;
use freecg_overlay::catalog::Topic;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

/// The best files by their words are looked at even if no entry point is in them.
const DIRECT: usize = 12;
/// Such a file needs this share of the best score, and shows this many symbols.
const DIRECT_MIN: f64 = 0.3;
const DIRECT_NODES: usize = 3;
/// The most that links add to the score of a file. The topic gives up to 1.
const LINKS: f64 = 0.3;
/// A file below this share of the best score is not shown.
const FLOOR: f64 = 0.45;

pub struct Group {
    pub file: String,
    pub nodes: Vec<Node>,
    pub score: u32,
}

#[derive(Default)]
pub struct Ranked {
    /// Every file of the subgraph, as found.
    pub groups: Vec<Group>,
    /// Relevant groups, best first.
    pub order: Vec<usize>,
    pub central: HashSet<String>,
    /// Entry points and named symbols.
    pub entries: HashSet<String>,
    /// Nodes one edge away from an entry.
    pub connected: HashSet<String>,
}

fn low_value(path: &str) -> bool {
    regex!(concat!(
        r"/(tests?|__tests?__|spec)/|_test\.go$|(?:^|/)test_[^/]+\.py$|_test\.py$",
        r"|_(spec|test)\.rb$|\.(test|spec)\.[jt]sx?$|(test|spec|tests)\.(java|kt|scala)$",
        r"|(tests?|spec)\.cs$|tests?\.swift$|_test\.dart$",
        r"|(?-u:\b)(icons?|i18n)(?-u:\b)"
    ))
    .is_match(&path.to_lowercase())
}

/// Random walk with restart from the seeds over calls and references. A file
/// that only shares a word with the query gets almost no weight.
fn relevance(nodes: &Nodes, edges: &[Link], seeds: &HashSet<String>) -> Vec<f64> {
    let count = nodes.len();
    let mut adjacent: Vec<Vec<usize>> = vec![Vec::new(); count];
    for e in edges {
        let ranked = matches!(
            e.kind.as_str(),
            "calls"
                | "references"
                | "extends"
                | "implements"
                | "overrides"
                | "instantiates"
                | "returns"
                | "type_of"
                | "imports"
        );
        let ends = (nodes.position(&e.source), nodes.position(&e.target));
        if let (true, (Some(a), Some(b))) = (ranked && e.source != e.target, ends) {
            adjacent[a].push(b);
            adjacent[b].push(a);
        }
    }
    let mut restart: Vec<f64> = (nodes.iter())
        .map(|n| f64::from(u8::from(seeds.contains(&n.id))))
        .collect();
    if restart.iter().all(|r| *r == 0.0) {
        restart.fill(1.0);
    }
    let sum: f64 = restart.iter().sum();
    restart.iter_mut().for_each(|r| *r /= sum);
    let mut weight = restart.clone();
    for _ in 0..25 {
        let mut next = vec![0.0; count];
        for (i, w) in weight.iter().enumerate() {
            if adjacent[i].is_empty() {
                next[i] += w;
            }
            let share = w / adjacent[i].len() as f64;
            for j in &adjacent[i] {
                next[*j] += share;
            }
        }
        for i in 0..count {
            weight[i] = (1.0 - 0.25) * next[i] + 0.25 * restart[i];
        }
    }
    weight
}

/// Types in the signatures of the named callables. They can share no word with
/// the query and still be what an edit would change.
fn signature_types(g: &Graph, graph: &Subgraph, seeds: &Seeds) -> Outcome<Vec<Node>> {
    let named = |id: &&String| graph.nodes.get(id).is_some_and(|n| callable(&n.kind));
    let callables: Vec<&str> = (seeds.first.iter().filter(named))
        .map(String::as_str)
        .collect();
    g.warm(callables.iter().copied(), Outgoing)?;
    let mut targets = Vec::new();
    for id in callables {
        for e in g.edges(id, Outgoing)?.iter() {
            if matches!(e.kind.as_str(), "references" | "type_of" | "returns") {
                targets.push(e.target.clone());
            }
        }
    }
    g.fetch(targets.iter().map(String::as_str))?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in targets {
        let Some(n) = g.node(&id)?.filter(|n| !seeds.all.contains(&n.id)) else {
            continue;
        };
        let kind = matches!(
            n.kind.as_str(),
            "class" | "struct" | "interface" | "trait" | "protocol" | "enum" | "type_alias"
        );
        if kind && seen.insert(id) {
            out.push(n);
        }
    }
    Ok(out)
}

/// The symbols of a file that share most with a question.
pub fn best_in(g: &Graph, file: &str, topic: &Topic) -> Outcome<Vec<Node>> {
    // Without its source, the names have to do.
    let lines = (g.source(file)).map_or_else(|_| vec![], |s| topic.lines(&s.text));
    let mut found: Vec<(f64, Node)> = (g.catalog.in_file(file)?.into_iter())
        .filter(|n| !matches!(n.kind.as_str(), "import" | "export" | "parameter"))
        // The line of a configuration key holds its value, often a secret.
        .filter(|n| n.kind != "constant" || !config(&n.detail.language))
        .map(|n| {
            let whole = f64::from(u8::from(n.kind == "file"));
            let score = topic.covers(&n) + topic.covers_inside(&n, &lines) - whole;
            (score, g.adopt(n))
        })
        .collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.truncate(DIRECT_NODES);
    Ok(found.into_iter().map(|(_, n)| n).collect())
}

pub fn rank(
    g: &Graph,
    query: &str,
    topic: Option<&Topic>,
    graph: &mut Subgraph,
    seeds: &Seeds,
    chosen: &HashSet<String>,
) -> Outcome<Ranked> {
    let mut out = Ranked {
        entries: graph.roots.iter().chain(&seeds.all).cloned().collect(),
        ..Ranked::default()
    };
    for e in &graph.edges {
        if out.entries.contains(&e.source) {
            out.connected.insert(e.target.clone());
        }
        if out.entries.contains(&e.target) {
            out.connected.insert(e.source.clone());
        }
    }
    let types = signature_types(g, graph, seeds)?;

    let mut at: HashMap<String, usize> = HashMap::new();
    for n in graph.nodes.iter() {
        // The line of a configuration key holds its value, often a secret.
        if matches!(n.kind.as_str(), "import" | "export")
            || (n.kind == "constant" && config(&n.detail.language))
        {
            continue;
        }
        let i = *at.entry(n.file.clone()).or_insert_with(|| {
            out.groups.push(Group {
                file: n.file.clone(),
                nodes: Vec::new(),
                score: 0,
            });
            out.groups.len() - 1
        });
        out.groups[i].nodes.push(n.clone());
        out.groups[i].score += if seeds.all.contains(&n.id) {
            50
        } else if out.entries.contains(&n.id) {
            10
        } else if out.connected.contains(&n.id) {
            3
        } else {
            1
        };
    }
    for (file, score) in topic.iter().flat_map(|t| t.files.iter().take(DIRECT)) {
        if *score < DIRECT_MIN || at.contains_key(file) {
            continue;
        }
        g.check()?;
        let nodes = best_in(g, file, topic.expect("it has files"))?;
        if nodes.is_empty() {
            continue;
        }
        for n in &nodes {
            graph.nodes.insert(n);
        }
        at.insert(file.clone(), out.groups.len());
        out.groups.push(Group {
            file: file.clone(),
            nodes,
            score: 1,
        });
    }
    // With a topic, the score below decides which files are good enough.
    let on_topic = |file: &str| topic.is_some_and(|t| t.score(file) > 0.0);
    let mut order: Vec<usize> = (0..out.groups.len())
        .filter(|i| out.groups[*i].score >= 3 || on_topic(&out.groups[*i].file))
        .collect();
    // What the query names stays, wherever it is.
    let asked: HashSet<&str> = (seeds.first.iter())
        .filter_map(|id| Some(graph.nodes.get(id)?.file.as_str()))
        .collect();
    let about_tests = regex!(r"(?i-u:\b(test|tests|testing|spec|verify|verifies)\b)");
    if !about_tests.is_match(query) {
        let useful = |i: &usize| {
            let file = out.groups[*i].file.as_str();
            !low_value(file) || asked.contains(file)
        };
        if order.iter().filter(|i| useful(i)).count() >= 2 {
            order.retain(useful);
        }
    }

    let front = |i: &usize| {
        let file = out.groups[*i].file.as_str();
        !g.last(file) || asked.contains(file)
    };
    if order.iter().any(front) {
        order.retain(front);
    }

    let lower = query.to_lowercase();
    let mut words: Vec<&str> = lower
        .split(space)
        .filter(|w| super::super::tools::units(w) >= 3)
        .collect();
    words.sort_unstable();
    words.dedup();
    let mut hits: HashMap<String, usize> = HashMap::new();
    for i in &order {
        g.check()?;
        let group = &out.groups[*i];
        let mut text = group.file.to_lowercase();
        for n in &group.nodes {
            text.push(' ');
            text += &n.name.to_lowercase();
        }
        let count = words.iter().filter(|w| text.contains(*w)).count();
        hits.insert(group.file.clone(), count);
    }
    let hits = |file: &str| hits.get(file).copied().unwrap_or(0);

    let mut weights: HashMap<String, f64> = HashMap::new();
    let mut found: Vec<&str> = Vec::new();
    // A named file leads anyway. It must not pull the rest to its surroundings.
    let mut starts = out.entries.clone();
    starts.retain(|id| graph.roots.contains(id) || !chosen.contains(id));
    let relevance = relevance(&graph.nodes, &graph.edges, &starts);
    for (n, weight) in graph.nodes.iter().zip(relevance) {
        if !weights.contains_key(&n.file) {
            found.push(&n.file);
        }
        *weights.entry(n.file.clone()).or_default() += weight;
    }
    let weight = |file: &str| weights.get(file).copied().unwrap_or(0.0);
    let most = weights.values().copied().fold(0.0, f64::max);

    found.retain(|f| weight(f) > 0.0 && hits(f) >= 1);
    found.sort_by(|a, b| {
        weight(b)
            .total_cmp(&weight(a))
            .then_with(|| hits(b).cmp(&hits(a)))
    });
    out.central = found.iter().take(2).map(|f| f.to_string()).collect();
    let files = |ids: &mut dyn Iterator<Item = &String>| -> HashSet<String> {
        ids.filter_map(|id| Some(graph.nodes.get(id)?.file.clone()))
            .collect()
    };
    let entries = files(&mut out.entries.iter());
    let mut named = files(&mut seeds.first.iter());

    // Bring back the file of a signature type that would not show at all.
    let mut rescued: HashSet<String> = HashSet::new();
    for n in types {
        if weight(&n.file) >= most * 0.06 || hits(&n.file) >= 2 {
            continue;
        }
        rescued.insert(n.file.clone());
        graph.nodes.insert(&n);
        let i = *at.entry(n.file.clone()).or_insert_with(|| {
            out.groups.push(Group {
                file: n.file.clone(),
                nodes: Vec::new(),
                score: 0,
            });
            out.groups.len() - 1
        });
        let group = &mut out.groups[i];
        if !group.nodes.iter().any(|known| known.id == n.id) {
            group.nodes.push(n);
        }
        group.score = group.score.max(45);
        if !order.contains(&i) {
            order.push(i);
        }
    }

    if most > 0.0 && topic.is_none() {
        let keep = |i: &usize| {
            let file = &out.groups[*i].file;
            weight(file) >= most * 0.06
                || out.central.contains(file)
                || entries.contains(file)
                || rescued.contains(file)
                || hits(file) >= 2
        };
        if order.iter().filter(|i| keep(i)).count() >= 2 {
            order.retain(keep);
        }
    }
    named.extend(rescued);
    if let Some(topic) = topic {
        // The words lead. The links lift files that the best symbols use.
        let score = |i: &usize| {
            let file = &out.groups[*i].file;
            topic.score(file) + weight(file) / most.max(f64::MIN_POSITIVE) * LINKS
        };
        // Room is better spent on good files than on more files.
        let floor = order.iter().map(score).fold(0.0, f64::max) * FLOOR;
        order.retain(|i| {
            let file = &out.groups[*i].file;
            named.contains(file) || seeds.types.contains(file) || score(i) >= floor
        });
        order.sort_by(|a, b| {
            let (x, y) = (&out.groups[*a], &out.groups[*b]);
            (named.contains(&y.file).cmp(&named.contains(&x.file)))
                .then_with(|| score(b).total_cmp(&score(a)))
                .then_with(|| generated(&x.file).cmp(&generated(&y.file)))
                .then_with(|| y.score.cmp(&x.score))
                .then_with(|| x.file.cmp(&y.file))
        });
        out.order = order;
        return Ok(out);
    }
    let agreed =
        |file: &String| hits(file) >= 2 && (entries.contains(file) || out.central.contains(file));
    sort(&mut order, |a, b| {
        let (a, b) = (&out.groups[*a], &out.groups[*b]);
        let gap = weight(&b.file) - weight(&a.file);
        (named.contains(&b.file).cmp(&named.contains(&a.file)))
            .then_with(|| agreed(&b.file).cmp(&agreed(&a.file)))
            .then_with(|| match gap.abs() > most * 0.01 {
                true => gap.total_cmp(&0.0),
                false => Ordering::Equal,
            })
            .then_with(|| hits(&b.file).cmp(&hits(&a.file)))
            .then_with(|| low_value(&a.file).cmp(&low_value(&b.file)))
            .then_with(|| generated(&a.file).cmp(&generated(&b.file)))
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| b.nodes.len().cmp(&a.nodes.len()))
    });
    out.order = order;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_value_paths() {
        for path in [
            "a/tests/x.rs",
            "x_test.go",
            "a/Icons/b.ts",
            "FooTests.swift",
            "a.spec.tsx",
        ] {
            assert!(low_value(path), "{path}");
        }
        for path in ["tests/x.rs", "latest.ts", "src/iconsole.ts"] {
            assert!(!low_value(path), "{path}");
        }
    }
}
