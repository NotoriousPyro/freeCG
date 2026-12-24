// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `findRelevantContext` of SpannerCG's src/context/index.ts with the options explore
//! uses: search in several ways, merge the scores, then walk the graph from
//! the best entry points. No search kind is an import, so the reference's step
//! that resolves imports has nothing to do here.
use super::{
    super::tools::{units, Outcome},
    graph::{Graph, Link, Node, Nodes, Subgraph},
    text::{regex, space},
};
use freecg_contracts::Direction::{Incoming, Outgoing};
use freecg_overlay::catalog::{
    rank::{is_test_file, stemmed_terms, stems, stop_word, words_about_tests, Paths},
    Filter, Infix, Topic,
};
use std::collections::{HashMap, HashSet};

const ENTRIES: usize = 8;
const DEPTH: usize = 3;
const MAX_NODES: usize = 200;
const MIN_SCORE: f64 = 0.2;
/// Files whose symbols join the entry points, and their least score.
const TOPIC_FILES: usize = 6;
const TOPIC_MIN: f64 = 0.4;
/// The words inside a symbol count only in files with this score.
const INSIDE_MIN: f64 = 0.2;
/// Pairs of words to look up as one name, and the most symbols such a name may have.
const MAX_PAIRS: usize = 12;
const PAIR_SYMBOLS: usize = 4;
/// What such a name adds to the score, where the best file has 1.
const SPELLED: f64 = 0.6;
/// Entry points in one file.
const PER_FILE: usize = 3;

const KINDS: [&str; 14] = [
    "function",
    "method",
    "class",
    "interface",
    "type_alias",
    "struct",
    "trait",
    "component",
    "route",
    "variable",
    "constant",
    "enum",
    "module",
    "namespace",
];
const TYPES: [&str; 7] = [
    "class",
    "interface",
    "struct",
    "trait",
    "protocol",
    "enum",
    "type_alias",
];
const CALLABLES: [&str; 3] = ["function", "method", "component"];

const COMMON: &str = "the and for with from this that have been will would could should does done
make made use used using work works find found show call called calling get set add all any how what
when where which who why not but are was were has had its can did may also into than then them each
other some such only same about after before between through during without again further once here
there both just more most very being having doing system need needs want wants like look change
changes changed changing layer handle handles handling incoming outgoing data flow flows level
levels request requests response responses implement implements implementation interface interfaces
class classes method methods trigger triggers affected affect affects else code failing failed
silently decide decides return returns returned take takes taken check checks checked create creates
created read reads write writes written start starts stop stops run runs running";

type Hit = (Node, f64);

fn rank(hits: &mut [Hit]) {
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
}

/// Words of a question that look like symbols.
fn symbols(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |s: &str| {
        if seen.insert(s.to_owned()) {
            out.push(s.to_owned());
        }
    };
    for (pattern, least) in [
        (
            regex!(r"(?-u:\b)(?:[A-Z][a-z]+(?:[A-Z][a-z]*)*|[a-z]+(?:[A-Z][a-z]*)+)(?-u:\b)"),
            2,
        ),
        (
            regex!(r"(?-u:\b)[A-Za-z][A-Za-z0-9]*(?:_[A-Za-z0-9]+)+(?-u:\b)"),
            3,
        ),
        (regex!(r"(?-u:\b)[A-Z]{2,}(?-u:\b)"), 2),
    ] {
        for m in pattern.find_iter(query).filter(|m| m.len() >= least) {
            add(m.as_str());
        }
    }
    let dotted = regex!(r"(?-u:\b)[a-zA-Z][a-zA-Z0-9]*(?:\.[a-zA-Z][a-zA-Z0-9]*)+(?-u:\b)");
    for m in dotted.find_iter(query) {
        add(m.as_str());
        m.as_str()
            .split('.')
            .filter(|p| p.len() >= 2)
            .for_each(&mut add);
    }
    for m in regex!(r"(?-u:\b)[a-z][a-z0-9]{2,}(?-u:\b)").find_iter(query) {
        add(m.as_str());
    }
    let common: HashSet<&str> = COMMON.split_whitespace().collect();
    out.retain(|s| !common.contains(s.to_lowercase().as_str()));
    out
}

/// Names that two words next to each other can spell: `node id` is `node_id` or `nodeId`.
fn pairs(query: &str) -> Vec<String> {
    let common: HashSet<&str> = COMMON.split_whitespace().collect();
    let mut out = Vec::new();
    // Punctuation ends a phrase.
    for phrase in query.split(|c: char| !c.is_alphanumeric() && c != ' ') {
        let words: Vec<String> = phrase.split_whitespace().map(str::to_lowercase).collect();
        for pair in words.windows(2) {
            let plain = |w: &String| w.len() >= 2 && !stop_word(w) && !common.contains(w.as_str());
            if pair.iter().all(plain) && out.len() < MAX_PAIRS * 2 {
                out.extend([pair.concat(), pair.join("_")]);
            }
        }
    }
    out
}

/// A name the user typed on purpose rather than a plain word.
fn distinctive(word: &str) -> bool {
    word.contains(|c: char| c == '_' || c.is_ascii_digit())
        || word.chars().skip(1).any(|c| c.is_ascii_uppercase())
}

fn title(word: &str) -> String {
    let (first, rest) = word.split_at(1);
    first.to_ascii_uppercase() + &rest.to_ascii_lowercase()
}

/// Exact names, then type names that start with a word or its stem.
fn by_name(g: &Graph, symbols: &[String]) -> Outcome<Vec<Hit>> {
    if symbols.is_empty() {
        return Ok(vec![]);
    }
    let rows = (g.catalog).exact(symbols, ENTRIES * 5, &KINDS, g.cancel)?;
    let mut hits: Vec<Hit> = rows.into_iter().map(|(n, s)| (g.adopt(n), s)).collect();
    if hits.len() > 1 {
        let mut names: HashMap<String, HashSet<String>> = HashMap::new();
        for (n, _) in &hits {
            (names.entry(n.file.clone()).or_default()).insert(n.name.to_lowercase());
        }
        for (n, score) in &mut hits {
            *score += (names[&n.file].len() - 1) as f64 * 20.0;
        }
        rank(&mut hits);
    }
    hits.truncate(ENTRIES * 2);

    let mut seen: HashSet<String> = hits.iter().map(|(n, _)| n.id.clone()).collect();
    let mut words = symbols.to_vec();
    let mut known: HashSet<String> = symbols.iter().cloned().collect();
    for symbol in symbols {
        words.extend(
            stems(&symbol.to_lowercase())
                .into_iter()
                .filter(|s| known.insert(s.clone())),
        );
    }
    let filter = Filter {
        kinds: TYPES.map(str::to_owned).to_vec(),
        languages: vec![],
    };
    for word in words {
        let titled = title(&word);
        if titled == word {
            continue;
        }
        g.check()?;
        let lower = titled.to_lowercase();
        let mut found: Vec<Hit> = (g.catalog.search_prefix(&titled, 30, &filter)?.into_iter())
            .filter(|(n, _)| n.name.to_lowercase().starts_with(&lower))
            .map(|(n, score)| {
                let extra = units(&n.name) as f64 - titled.len() as f64;
                let brevity = (10.0 - extra / 3.0).max(0.0);
                (g.adopt(n), score + 15.0 + brevity)
            })
            .collect();
        rank(&mut found);
        for hit in found.into_iter().take(ENTRIES) {
            if seen.insert(hit.0.id.clone()) {
                hits.push(hit);
            }
        }
    }
    rank(&mut hits);
    hits.truncate(ENTRIES * 3);
    Ok(hits)
}

/// Full-text search for each term. A node found by several terms gains.
fn by_text(g: &Graph, terms: &[String]) -> Outcome<Vec<Hit>> {
    let mut hits: Vec<(Node, f64, usize)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for term in terms {
        for (n, score) in g.search(term, ENTRIES * 2, &KINDS)? {
            if let Some(i) = at.get(&n.id) {
                hits[*i].1 = hits[*i].1.max(score);
                hits[*i].2 += 1;
            } else {
                at.insert(n.id.clone(), hits.len());
                hits.push((n, score, 1));
            }
        }
    }
    let mut hits: Vec<Hit> = hits
        .into_iter()
        .map(|(n, score, count)| (n, score + (count - 1) as f64 * 5.0))
        .collect();
    rank(&mut hits);
    hits.truncate(ENTRIES * 2);
    Ok(hits)
}

/// One file can hold most of a small project's calls. Prefer its directory.
fn boost_core(g: &Graph, hits: &mut [Hit]) -> Outcome<()> {
    let low = regex!(concat!(
        r"(?:^|/)(tests?|__tests?__|spec)/|_test\.go$|(?:^|/)test_[^/]+\.py$|_test\.py$",
        r"|_(spec|test)\.rb$|\.(test|spec)\.[jt]sx?$|(test|spec|tests)\.(java|kt|scala)$",
        r"|(tests?|spec)\.cs$|tests?\.swift$|_test\.dart$"
    ));
    let mut files = (g.catalog.busiest(g.cancel)?.iter())
        .filter(|(f, _)| !low.is_match(&f.to_lowercase()) && !super::super::symbols::generated(f))
        .filter(|(f, _)| !g.last(f));
    let Some((file, count)) = files.next().filter(|f| f.1 >= 20) else {
        return Ok(());
    };
    let next = files.next().map_or(0, |f| f.1);
    if let Some(slash) = file.rfind('/').filter(|i| *i > 0 && *count >= 3 * next) {
        for (n, score) in hits {
            if n.file.starts_with(&file[..=slash]) {
                *score += 25.0;
            }
        }
    }
    Ok(())
}

/// Several distinct words in one name or directory beat one word. Stems of the
/// same word count once.
fn boost_agreement(hits: &mut [Hit], terms: &[String], symbols: &[String], exact: &[Hit]) {
    if terms.len() < 2 {
        return;
    }
    let mut sorted: Vec<&str> = terms.iter().map(String::as_str).collect();
    sorted.sort_by_key(|t| std::cmp::Reverse(t.len()));
    let mut assigned = vec![false; sorted.len()];
    let mut groups: Vec<Vec<&str>> = Vec::new();
    for i in 0..sorted.len() {
        if assigned[i] {
            continue;
        }
        let mut group = vec![sorted[i]];
        assigned[i] = true;
        for j in i + 1..sorted.len() {
            // Only a shorter or equal word can follow.
            if !assigned[j] && sorted[i].contains(sorted[j]) {
                assigned[j] = true;
                group.push(sorted[j]);
            }
        }
        groups.push(group);
    }
    let named: HashSet<String> = symbols
        .iter()
        .filter(|s| distinctive(s))
        .map(|s| s.to_lowercase())
        .collect();
    let exact: HashSet<&str> = exact.iter().map(|(n, _)| n.id.as_str()).collect();
    for (n, score) in hits.iter_mut() {
        let name = n.name.to_lowercase();
        let path = n.file.to_lowercase();
        let dirs: Vec<&str> = path
            .rsplit_once('/')
            .map_or(".", |p| p.0)
            .split('/')
            .collect();
        let count = groups
            .iter()
            .filter(|group| group.iter().any(|t| name.contains(t) || dirs.contains(t)))
            .count();
        let known = exact.contains(n.id.as_str());
        if count >= 2 {
            *score *= 1.0 + count as f64 * 0.5;
        } else if !known {
            *score *= 0.6;
        } else if !named.contains(&name) {
            *score *= 0.3;
        }
    }
    rank(hits);
}

/// Words inside compound names, which full-text search cannot find.
fn inside_names(g: &Graph, query: &str, symbols: &[String], hits: &mut Vec<Hit>) -> Outcome<()> {
    let tests = words_about_tests(query);
    let paths = Paths::new(query, &HashSet::new());
    let mut titles: Vec<String> = Vec::new();
    let mut known = HashSet::new();
    for symbol in symbols {
        let titled = title(symbol);
        if titled.len() >= 3 && known.insert(titled.clone()) {
            titles.push(titled);
        }
    }
    let found: Vec<Infix> = (g.catalog).infixes(&titles, &[&TYPES, &CALLABLES], 200, g.cancel)?;
    let mut seen: HashSet<String> = hits.iter().map(|(n, _)| n.id.clone()).collect();
    let skip = |file: &str| (!tests && is_test_file(file)) || g.last(file);

    // First a word that starts at a capital inside the name.
    let mut camel: Vec<(Hit, usize)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (titled, rows) in titles.iter().zip(&found) {
        let lower = titled.to_ascii_lowercase();
        let mut rows: Vec<(&_, f64)> = (rows.inside.iter())
            .filter(|n| {
                let bytes = n.name.as_bytes();
                n.name.to_ascii_lowercase().find(&lower).is_some_and(|i| {
                    i > 0 && bytes[i].is_ascii_uppercase() && bytes[i - 1].is_ascii_alphabetic()
                }) && !seen.contains(&n.id)
                    && !skip(&n.file)
            })
            .map(|n| {
                let extra = units(&n.name) as f64 - titled.len() as f64;
                let brevity = (6.0 - extra / 4.0).max(0.0);
                (n, 8.0 + brevity + paths.score(&n.file))
            })
            .collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (n, score) in rows.into_iter().take(ENTRIES.div_ceil(2) * 4) {
            if let Some(i) = at.get(&n.id) {
                camel[*i].1 += 1;
            } else {
                at.insert(n.id.clone(), camel.len());
                camel.push(((g.adopt(n.clone()), score), 1));
            }
        }
    }
    let mut camel: Vec<Hit> = camel
        .into_iter()
        .map(|((n, score), count)| {
            let count = count as f64;
            (n, score * (1.0 + count) + (count - 1.0) * 30.0)
        })
        .collect();
    rank(&mut camel);
    for hit in camel.into_iter().take(ENTRIES) {
        seen.insert(hit.0.id.clone());
        hits.push(hit);
    }

    // Then names with two or more of the words anywhere.
    if symbols.len() < 2 {
        return Ok(());
    }
    let mut compound: Vec<(&_, usize)> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for n in found.iter().flat_map(|rows| &rows.anywhere) {
        if let Some(i) = at.get(n.id.as_str()) {
            compound[*i].1 += 1;
        } else if !seen.contains(&n.id) && !skip(&n.file) {
            at.insert(&n.id, compound.len());
            compound.push((n, 1));
        }
    }
    let mut compound: Vec<Hit> = compound
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|(n, count)| {
            let brevity = (6.0 - units(&n.name) as f64 / 8.0).max(0.0);
            let score = 10.0 + (count - 1) as f64 * 20.0 + paths.score(&n.file) + brevity;
            (g.adopt(n.clone()), score)
        })
        .collect();
    rank(&mut compound);
    hits.extend(compound.into_iter().take(ENTRIES.div_ceil(2)));
    Ok(())
}

fn entries(g: &Graph, query: &str, topic: Option<&Topic>) -> Outcome<Vec<Node>> {
    let symbols = symbols(query);
    let terms = stemmed_terms(query);
    let exact = by_name(g, &symbols)?;
    let mut hits = exact.clone();
    let at: HashMap<String, usize> = (hits.iter().enumerate())
        .map(|(i, (n, _))| (n.id.clone(), i))
        .collect();
    // The words of whole files find more than a search for names does.
    let texts = match topic {
        Some(_) => vec![],
        None => by_text(g, &terms)?,
    };
    for (n, score) in texts {
        match at.get(&n.id) {
            Some(i) => hits[*i].1 = hits[*i].1.max(score),
            None => hits.push((n, score)),
        }
    }
    if !words_about_tests(query) {
        for (n, score) in &mut hits {
            if is_test_file(&n.file) {
                *score *= 0.3;
            }
        }
    }
    for (n, score) in &mut hits {
        if g.last(&n.file) {
            *score *= 0.3;
        }
    }
    boost_core(g, &mut hits)?;
    boost_agreement(&mut hits, &terms, &symbols, &exact);
    if topic.is_none() && !symbols.is_empty() {
        inside_names(g, query, &symbols, &mut hits)?;
    }
    rank(&mut hits);
    hits.truncate(ENTRIES * 3);
    hits.retain(|(_, score)| *score >= MIN_SCORE);
    match topic {
        Some(topic) => on_topic(g, topic, &symbols, &pairs(query), hits),
        None => Ok(hits.into_iter().take(ENTRIES).map(|(n, _)| n).collect()),
    }
}

/// Prefer hits in the files that the question is about, and add the best
/// symbols of those files. A name that was typed as a symbol stays first.
fn on_topic(
    g: &Graph,
    topic: &Topic,
    symbols: &[String],
    pairs: &[String],
    hits: Vec<Hit>,
) -> Outcome<Vec<Node>> {
    let typed: HashSet<&str> = (symbols.iter().map(String::as_str))
        .filter(|s| distinctive(s))
        .collect();
    let mut pool: Vec<Node> = hits.into_iter().map(|(n, _)| n).collect();
    let mut seen: HashSet<String> = pool.iter().map(|n| n.id.clone()).collect();
    let mut spelled: HashSet<String> = HashSet::new();
    let kinds = [&TYPES[..], &CALLABLES].concat();
    for pair in pairs.chunks(2) {
        let found = g.catalog.exact(pair, PAIR_SYMBOLS * 4, &kinds, g.cancel)?;
        if found.len() > PAIR_SYMBOLS {
            continue;
        }
        for (n, _) in found.into_iter().filter(|(n, _)| !g.last(&n.file)) {
            spelled.insert(n.id.clone());
            if seen.insert(n.id.clone()) {
                pool.push(g.adopt(n));
            }
        }
    }
    let near = |score: f64| score >= TOPIC_MIN;
    for (file, _) in (topic.files.iter().take(TOPIC_FILES)).filter(|f| near(f.1)) {
        g.check()?;
        for n in g.catalog.in_file(file)? {
            if KINDS.contains(&n.kind.as_str()) && seen.insert(n.id.clone()) {
                pool.push(g.adopt(n));
            }
        }
    }
    let mut lines: HashMap<&str, Vec<(u32, usize)>> = HashMap::new();
    let mut covers = Vec::with_capacity(pool.len());
    for n in &pool {
        let mut score = topic.covers(n);
        if topic.score(&n.file) >= INSIDE_MIN {
            if !lines.contains_key(n.file.as_str()) {
                g.check()?;
                // A file that is gone by now has no lines.
                let source = g.source(&n.file);
                let found = source.map_or_else(|_| vec![], |s| topic.lines(&s.text));
                lines.insert(&n.file, found);
            }
            score += topic.covers_inside(n, &lines[n.file.as_str()]);
        }
        covers.push(score);
    }
    drop(lines);
    let most = covers.iter().copied().fold(1e-9, f64::max);
    let mut hits: Vec<Hit> = (pool.into_iter().zip(covers))
        .map(|(n, covers)| {
            let size = f64::from(n.detail.end_line.saturating_sub(n.line) + 1);
            let named = f64::from(u8::from(typed.contains(n.name.as_str()))) * 3.0;
            // A longer body shows more of the answer.
            let body = size.ln().min(4.0) * 0.05;
            let spelled = f64::from(u8::from(spelled.contains(&n.id))) * SPELLED;
            let score = named + spelled + topic.score(&n.file) + covers / most + body;
            (n, score)
        })
        .collect();
    rank(&mut hits);
    let mut files: HashMap<String, usize> = HashMap::new();
    hits.retain(|(n, _)| {
        let count = files.entry(n.file.clone()).or_default();
        *count += 1;
        *count <= PER_FILE
    });
    Ok(hits.into_iter().take(ENTRIES).map(|(n, _)| n).collect())
}

fn hierarchical(kind: &str) -> bool {
    matches!(
        kind,
        "class" | "interface" | "struct" | "trait" | "protocol"
    )
}

/// A type and its ancestors, depth first. The reference also means to list
/// descendants, but its shared visited set stops that walk at the start.
fn ancestors(g: &Graph, id: &str, nodes: &mut Nodes, edges: &mut Vec<Link>) -> Outcome<()> {
    let links = g.edges(id, Outgoing)?;
    let parents = links.iter().filter(|e| super::graph::inherits(e));
    g.fetch(parents.clone().map(|e| e.target.as_str()))?;
    for e in parents {
        if let Some(n) = g.node(&e.target)? {
            if nodes.insert(&n) {
                edges.push(e.clone());
                ancestors(g, &n.id, nodes, edges)?;
            }
        }
    }
    Ok(())
}

/// Breadth first in both directions, structure before calls before the rest.
fn walk(g: &Graph, start: &Node, limit: usize) -> Outcome<(Nodes, Vec<Link>)> {
    let mut nodes: Nodes = [start].into_iter().collect();
    let mut edges: Vec<Link> = Vec::new();
    let mut wave = vec![start.clone()];
    for _ in 0..DEPTH {
        if wave.is_empty() || nodes.len() >= limit {
            break;
        }
        let ids: HashSet<&str> = wave.iter().map(|n| n.id.as_str()).collect();
        g.warm(ids.iter().copied(), Outgoing)?;
        g.warm(ids.iter().copied(), Incoming)?;
        let mut adjacent = Vec::with_capacity(wave.len());
        for n in &wave {
            let (out, back) = (g.edges(&n.id, Outgoing)?, g.edges(&n.id, Incoming)?);
            // An edge within the wave belongs to its source.
            let back = back.iter().filter(|e| !ids.contains(e.source.as_str()));
            let mut list: Vec<Link> = out.iter().chain(back).cloned().collect();
            list.sort_by_key(|e| match e.kind.as_str() {
                "contains" => 0,
                "calls" => 1,
                _ => 2,
            });
            adjacent.push(list);
        }
        let other = |n: &Node, e: &Link| {
            if e.source == n.id {
                &e.target
            } else {
                &e.source
            }
            .clone()
        };
        let wanted: Vec<String> = (wave.iter().zip(&adjacent))
            .flat_map(|(n, list)| list.iter().map(|e| other(n, e)))
            .collect();
        g.fetch(wanted.iter().map(String::as_str))?;
        let mut next = Vec::new();
        for (n, list) in wave.iter().zip(&adjacent) {
            if nodes.len() >= limit {
                break;
            }
            for e in list {
                let Some(found) = g.node(&other(n, e))? else {
                    continue;
                };
                if !KINDS.contains(&found.kind.as_str()) {
                    continue;
                }
                if !nodes.contains(&found.id) {
                    if nodes.len() >= limit {
                        continue;
                    }
                    nodes.insert(&found);
                    next.push(found);
                }
                // The caller drops repeated edges.
                edges.push(e.clone());
            }
        }
        wave = next;
    }
    Ok((nodes, edges))
}

type Key = (String, String, String);
fn key(e: &Link) -> Key {
    (e.source.clone(), e.target.clone(), e.kind.clone())
}

pub fn relevant(g: &Graph, query: &str, topic: Option<&Topic>) -> Outcome<Subgraph> {
    let mut out = Subgraph::default();
    if query.trim_matches(space).is_empty() {
        return Ok(out);
    }
    let entries = entries(g, query, topic)?;
    let mut nodes: Nodes = entries.iter().collect();
    let mut edges: Vec<Link> = Vec::new();
    let mut known: HashSet<Key> = HashSet::new();
    let mut roots: Vec<String> = entries.iter().map(|n| n.id.clone()).collect();

    // Supertypes first, since the walk can spend its budget on members. The
    // second pass also covers the supertypes found by the first.
    let most = MAX_NODES.div_ceil(4);
    let mut added = 0;
    for n in entries.iter().filter(|n| hierarchical(&n.kind)) {
        if added >= most {
            break;
        }
        let (mut family, mut links) = ([n].into_iter().collect(), Vec::new());
        ancestors(g, &n.id, &mut family, &mut links)?;
        added += family.iter().filter(|n| nodes.insert(n)).count();
        edges.extend(links.into_iter().filter(|e| known.insert(key(e))));
    }
    if added > 0 {
        let parents: Vec<Node> = (nodes.iter())
            .filter(|n| hierarchical(&n.kind) && !roots.contains(&n.id))
            .cloned()
            .collect();
        for n in parents {
            if added >= most {
                break;
            }
            let (mut family, mut links) = ([&n].into_iter().collect::<Nodes>(), Vec::new());
            ancestors(g, &n.id, &mut family, &mut links)?;
            for n in family.iter() {
                if added < most && nodes.insert(n) {
                    added += 1;
                }
            }
            for e in links {
                if nodes.contains(&e.source) && nodes.contains(&e.target) && known.insert(key(&e)) {
                    edges.push(e);
                }
            }
        }
    }
    for n in &entries {
        let (found, links) = walk(g, n, MAX_NODES.div_ceil(entries.len()))?;
        found.iter().for_each(|n| {
            nodes.insert(n);
        });
        edges.extend(links.into_iter().filter(|e| known.insert(key(e))));
    }

    if nodes.len() > MAX_NODES {
        let mut order: Vec<&str> = roots.iter().map(String::as_str).collect();
        let mut near: HashSet<&str> = order.iter().copied().collect();
        for e in &edges {
            for (a, b) in [(&e.source, &e.target), (&e.target, &e.source)] {
                if near.contains(a.as_str()) && near.insert(b) {
                    order.push(b);
                }
            }
        }
        let first = order.iter().filter_map(|id| nodes.get(id));
        let rest = nodes.iter().filter(|n| !near.contains(n.id.as_str()));
        nodes = first.chain(rest).take(MAX_NODES).collect();
    }

    // No file may fill the result, and test files get a small share.
    let mut files: HashMap<&str, Vec<&Node>> = HashMap::new();
    for n in nodes.iter() {
        files.entry(&n.file).or_default().push(n);
    }
    let mut dropped: HashSet<String> = HashSet::new();
    for list in files.values_mut().filter(|l| l.len() > MAX_NODES / 5) {
        list.sort_by_key(|n| {
            let kind = match n.kind.as_str() {
                "class" | "interface" | "struct" | "trait" | "protocol" | "enum" => 3,
                "method" | "function" => 1,
                _ => 0,
            };
            std::cmp::Reverse(kind + if roots.contains(&n.id) { 10 } else { 0 })
        });
        dropped.extend(list[MAX_NODES / 5..].iter().map(|n| n.id.clone()));
    }
    nodes.remove(&dropped);
    if !words_about_tests(query) {
        let extra: HashSet<String> = (nodes.iter())
            .filter(|n| is_test_file(&n.file))
            .skip(MAX_NODES * 15 / 100)
            .map(|n| n.id.clone())
            .collect();
        nodes.remove(&extra);
        roots.retain(|id| !extra.contains(id));
    }

    // Reconnect the chosen nodes: separate walks do not see each other.
    edges.retain(|e| nodes.contains(&e.source) && nodes.contains(&e.target));
    let mut known: HashSet<Key> = edges.iter().map(key).collect();
    let mut ids: Vec<&str> = nodes.iter().map(|n| n.id.as_str()).collect();
    ids.sort_unstable();
    g.warm(ids.iter().copied(), Outgoing)?;
    for id in ids {
        for e in g.edges(id, Outgoing)?.iter() {
            let kind = matches!(
                e.kind.as_str(),
                "calls" | "extends" | "implements" | "references" | "overrides"
            );
            if kind && nodes.contains(&e.target) && known.insert(key(e)) {
                edges.push(e.clone());
            }
        }
    }
    out.nodes = nodes;
    out.edges = edges;
    out.roots = roots;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_symbols_in_questions() {
        assert_eq!(
            symbols("How does UserService call app.isPackaged with MAX_RETRIES and REST_api undo?"),
            [
                "UserService",
                "isPackaged",
                "MAX_RETRIES",
                "REST_api",
                "app.isPackaged",
                "app",
                "undo"
            ]
        );
        assert!(symbols("how do the changes flow").is_empty());
        assert_eq!(
            pairs("where is the node id made (hash of row kind)"),
            ["nodeid", "node_id", "rowkind", "row_kind"]
        );
        assert!(distinctive("getUser") && distinctive("a_b") && distinctive("v2"));
        assert!(!distinctive("Screen") && !distinctive("flat"));
        assert_eq!(title("isPACKAGED"), "Ispackaged");
    }
}
