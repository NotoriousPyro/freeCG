// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The answer to a query that names symbols, which is what agents send most.
//! The named definitions come first and in full. What is left of a smaller
//! budget goes to the code around them, and gaps name what they leave out.
use super::{
    super::{
        symbols::{self, generated},
        tools::{config, plural, units, Outcome},
    },
    budget::Budget,
    excerpt::{tests_from, type_like, Excerpt},
    flow::Flow,
    graph::{callable, Graph, Node, Source},
    paths::Path,
    seeds::precise,
    text::{only_qualified, opens_question, regex, single, space, spelled, unprimed},
    NO_DEFINITION,
};
use freecg_contracts::Direction::{Incoming, Outgoing};
use freecg_overlay::catalog::{
    rank::{is_test_file, stop_word, words_about_tests},
    words::{stems_of, subject},
    Detail, Symbol,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    rc::Rc,
};

pub const MORE: &str = "> A gap names what it leaves out as `name:line`. If you need one, pass its exact name to `freecg_explore`, several at once. That is cheaper than Read.";
/// Names that one query may ask for.
const MOST_NAMES: usize = 32;
/// Definitions of one name.
const NAMESAKES: usize = 4;
/// A longer type is shown by its head, and gaps name its members.
const LONG_TYPE: u32 = 60;
const TYPE_HEAD: u32 = 24;
/// First lines of a long callable, and lines around its calls to other names.
const CALL_HEAD: u32 = 14;
const AROUND: u32 = 4;
/// A longer neighbour is only named.
const LONG_NEIGHBOUR: u32 = 80;
/// The least score of a neighbour.
const WEAKEST: f64 = 0.15;
/// Room for a file's heading and gaps.
const HEADING: usize = 160;
/// Room for a gap marker.
const MARKER: usize = 90;
/// Room for the closing lines.
const CLOSING: usize = 700;

/// Names and files in a query, in order.
#[derive(Default, Debug, PartialEq)]
struct Words {
    names: Vec<String>,
    files: Vec<String>,
    /// Types that only qualify another name.
    owners: Vec<String>,
}

fn words(query: &str, is_file: impl Fn(&str) -> Option<String>) -> Words {
    let symbol = regex!(r"^[A-Za-z_$][\w$]*(?:(?:::|\.)[\w$]+)*$");
    let mut out = Words::default();
    for part in query.split(|c| space(c) || ",;()[]{}<>\"`=|".contains(c)) {
        let part = part.trim_matches(|c| ".:!?*&#/".contains(c));
        // A name can end with a prime, but a quoted one does not.
        let whole = !part.starts_with('\'') && !unprimed(part).contains('\'');
        let parts = part.split(|c| c == '\'' && !whole);
        for part in parts.map(|p| p.trim_matches(|c| ".:!?*&#/".contains(c))) {
            if part.contains(['.', '/']) {
                if let Some(file) = is_file(part) {
                    if !out.files.contains(&file) {
                        out.files.push(file);
                    }
                    continue;
                }
            }
            let name = part.replace('#', ".");
            if name.len() >= 3
                && symbol.is_match(unprimed(&name))
                && !opens_question(query, &name)
                && !out.names.contains(&name)
            {
                // `Type::method` also asks about the type.
                let owner = name
                    .rsplit(['.', ':'])
                    .find(|p| !p.is_empty() && !name.ends_with(p));
                let owner = owner
                    .filter(|o| precise(o) && o.len() >= 3)
                    .map(str::to_owned);
                out.owners.extend(owner.filter(|o| !out.owners.contains(o)));
                out.names.push(name);
            }
        }
    }
    out.names.truncate(MOST_NAMES);
    out.owners.retain(|o| !out.names.contains(o));
    out
}

fn container(n: &Symbol) -> Option<String> {
    let mut parts = n.detail.qualified_name.rsplit(['.', ':', '#']);
    parts.next();
    parts.find(|p| !p.is_empty()).map(str::to_lowercase)
}

/// Whether a symbol is in a test file or in a test module of another file.
fn in_tests(g: &Graph, n: &Symbol) -> Outcome<bool> {
    Ok(is_test_file(&n.file)
        || (n.detail.language == "rust"
            && tests_from(&*g.source(&n.file)?).is_some_and(|line| n.line >= line)))
}

fn length(n: &Symbol) -> u32 {
    n.detail.end_line.saturating_sub(n.line) + 1
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |p| p.0)
}

/// Whether a name of the query is in the name of a file.
fn titled(path: &str, names: &HashSet<String>) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let stem = file.rsplit_once('.').map_or(file.as_str(), |p| p.0);
    names.contains(stem) || stem.split(['+', '.', '-']).any(|p| names.contains(p))
}

/// Whether a query has the small words of a sentence.
fn in_prose(query: &str) -> bool {
    query.split(space).any(|w| stop_word(&w.to_lowercase()))
}

struct Found {
    name: String,
    /// Best first.
    nodes: Vec<Node>,
    /// How many definitions there are.
    parts: usize,
    /// A plain word in a sentence, which is seldom a symbol.
    weak: bool,
    owner: bool,
}

/// Whether a definition can be what a name with another owner means. The namespace of a Lean
/// theorem is a part of its name, so `Nat.le_of` is not the `le_of` of a proof.
/// `h.le_of` can be any.
fn can_mean(n: &Symbol, name: &str) -> bool {
    !(n.detail.language == "lean" && owned(name)) || symbols::matches(n, name)
}

/// Whether a name starts with a namespace or type rather than a value.
fn owned(name: &str) -> bool {
    name.contains('.') && name.starts_with(char::is_uppercase)
}

/// Definitions of `Type.member`. A member that does not exist can be meant
/// loosely, as `fetch` for `fetch_async`.
fn qualified(g: &Graph, name: &str) -> Outcome<Vec<Node>> {
    let mut nodes = g.definitions(name)?.to_vec();
    nodes.retain(|n| symbols::matches(n, name));
    if !nodes.is_empty() {
        return Ok(nodes);
    }
    let mut parts = name.rsplit(['.', ':']).filter(|p| !p.is_empty());
    let (Some(last), Some(owner)) = (parts.next(), parts.next()) else {
        return Ok(nodes);
    };
    nodes = g.named(last)?;
    nodes.retain(|n| can_mean(n, name));
    if !nodes.is_empty() {
        return Ok(nodes);
    }
    let last = last.to_lowercase();
    for n in g
        .named(owner)?
        .iter()
        .filter(|n| type_like(&n.kind))
        .take(3)
    {
        let members = g.catalog.in_file(&n.file)?;
        let mut near: Vec<Symbol> = (members.into_iter())
            .filter(|m| callable(&m.kind) && container(m).as_deref() == Some(&owner.to_lowercase()))
            .filter(|m| m.name.to_lowercase().contains(&last))
            .collect();
        near.sort_by_key(|m| m.name.len());
        near.truncate(2);
        nodes.extend(near.into_iter().map(|m| g.adopt(m)));
    }
    Ok(nodes)
}

/// The definitions that each name means. Namesakes are told apart by the other
/// names of the query: their containers, files and directories.
fn resolve(g: &Graph, query: &str, words: &Words, own: &HashSet<String>) -> Outcome<Vec<Found>> {
    let tests = words_about_tests(query);
    // A query of one word means that name, however common the word is.
    let alone = single(query);
    let prose = !alone && in_prose(query);
    let mut found: Vec<Found> = Vec::new();
    let names = words.names.iter().map(|n| (n, false));
    for (name, owner) in names.chain(words.owners.iter().map(|n| (n, true))) {
        let mut nodes = match symbols::qualified(name) {
            true => qualified(g, name)?,
            false => g.named(name)?,
        };
        nodes.retain(|n| {
            // The line of a configuration key holds its value, often a secret.
            n.line > 0
                && !config(&n.detail.language)
                && !matches!(
                    n.kind.as_str(),
                    "file" | "import" | "export" | "parameter" | "namespace" | "module"
                )
        });
        if nodes
            .iter()
            .any(|n| callable(&n.kind) || type_like(&n.kind))
        {
            nodes.retain(|n| callable(&n.kind) || type_like(&n.kind));
        }
        if !tests && nodes.len() > 1 {
            let mut kept = Vec::new();
            for n in &nodes {
                if !in_tests(g, n)? {
                    kept.push(n.clone());
                }
            }
            if !kept.is_empty() {
                nodes = kept;
            }
        }
        found.push(Found {
            name: name.clone(),
            parts: nodes.len(),
            weak: prose && !precise(name),
            owner,
            nodes,
        });
    }

    let segments: HashSet<String> = (words.names.iter())
        .flat_map(|n| n.split(['.', ':']))
        .map(str::to_lowercase)
        .collect();
    // Files and directories by the number of names that point to them.
    let mut files: HashMap<String, usize> = HashMap::new();
    let mut folders: HashSet<String> = HashSet::new();
    for f in found.iter().filter(|f| precise(&f.name)) {
        let own: BTreeSet<&str> = f.nodes.iter().map(|n| n.file.as_str()).collect();
        if own.len() <= 3 {
            for file in own {
                *files.entry(file.into()).or_default() += 1;
                folders.insert(folder(file).into());
            }
        }
    }
    let many = (found.iter().filter(|f| f.nodes.len() > 1)).flat_map(|f| &f.nodes);
    g.warm(many.take(400).map(|n| n.id.as_str()), Incoming)?;
    for f in &mut found {
        let sure = alone || precise(&f.name) && (spelled(&f.name) || !prose);
        let mut scored: Vec<(f64, Node)> = Vec::new();
        for n in f.nodes.drain(..) {
            let inside = container(&n).is_some_and(|c| segments.contains(&c));
            let named = words.files.contains(&n.file);
            let shared = files.get(&n.file).copied().unwrap_or(0);
            if !sure && !inside && !named && shared == 0 {
                continue;
            }
            if f.weak && !(callable(&n.kind) && (named || (inside && shared > 0))) {
                continue;
            }
            let edges = g.edges(&n.id, Incoming)?;
            // A named file tells which namesake is meant by using it.
            let used = edges.iter().any(|e| own.contains(&e.source));
            let users = edges.len();
            let score = f64::from(u8::from(inside)) * 3.0
                + f64::from(u8::from(used)) * 3.0
                + f64::from(u8::from(named)) * 2.0
                + shared.min(3) as f64
                + f64::from(u8::from(titled(&n.file, &segments))) * 1.5
                + f64::from(u8::from(folders.contains(folder(&n.file)))) * 0.5
                - f64::from(u8::from(generated(&n.file))) * 2.0
                + f64::from(length(&n)).ln().min(4.0) * 0.3
                + (1.0 + users as f64).ln().min(4.0) * 0.2;
            scored.push((score, n));
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let best = scored.first().map_or(0.0, |s| s.0);
        let few = scored.len() <= 3;
        let most = match scored.first() {
            Some((_, n)) if type_like(&n.kind) => 2,
            _ => NAMESAKES,
        };
        f.nodes = (scored.into_iter())
            .filter(|(score, _)| few || *score >= best - 1.5)
            .take(most)
            .map(|(_, n)| n)
            .collect();
    }
    Ok(found)
}

/// Whether a word is part of the path of a shown file.
fn titled_by(page: &Page, word: &str) -> bool {
    let word = word.to_lowercase();
    (page.files.iter()).any(|f| f.path.to_lowercase().contains(&word))
}

/// The definitions of a file that a query is about, best first: those that
/// hold its lines, then those that share its words.
pub fn ranked_in<'s>(
    query: &str,
    lines: Option<(u32, u32)>,
    symbols: &'s [Symbol],
) -> Vec<&'s Symbol> {
    let subject = subject(query);
    let mut out: Vec<(usize, &Symbol)> = (symbols.iter())
        .filter(|n| callable(&n.kind) || type_like(&n.kind))
        .map(|n| {
            let name = stems_of(&n.name);
            let shared = subject.iter().filter(|w| name.contains(*w)).count();
            let holds = |(a, b): (u32, u32)| n.line <= b && n.detail.end_line >= a;
            let inside = callable(&n.kind) && lines.is_some_and(holds);
            (shared + usize::from(inside) * 100, n)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    out.sort_by_key(|(score, n)| (std::cmp::Reverse(*score), n.line));
    out.into_iter().map(|(_, n)| n).collect()
}

/// Code outside of all functions and types that has words of the query, such as the main
/// part of a script. The best comes first. Names of its functions and types are no such words.
pub fn loose(query: &str, symbols: &[Symbol], source: &Source) -> Vec<(u32, u32)> {
    const BLOCKS: usize = 3;
    const LONGEST: u32 = 40;
    let body = |n: &&Symbol| callable(&n.kind) || type_like(&n.kind);
    let name = |word: &&str| symbols.iter().filter(body).all(|n| n.name != *word);
    let words = query.split(|c: char| !(c.is_alphanumeric() || c == '_'));
    let words = subject(&words.filter(name).collect::<Vec<_>>().join(" "));
    if words.is_empty() {
        return vec![];
    }
    let mut free = vec![true; source.lines() + 2];
    for n in symbols {
        if callable(&n.kind) || type_like(&n.kind) || matches!(n.kind.as_str(), "import" | "export")
        {
            let last = (n.detail.end_line.max(n.line) as usize).min(source.lines());
            free[(n.line as usize).min(last)..=last].fill(false);
        }
    }
    let comment = |line: &str| {
        ["//", "/*", "*", "#", "--", ";"]
            .iter()
            .any(|c| line.starts_with(c))
    };
    let mut out: Vec<(usize, u32, u32)> = Vec::new();
    let mut start = None;
    for line in 1..=source.lines() as u32 + 1 {
        let inside = line <= source.lines() as u32
            && free[line as usize]
            && !source.cut(line, line).trim().is_empty();
        if inside {
            start.get_or_insert(line);
            continue;
        }
        let Some(first) = start.take() else {
            continue;
        };
        let mut block = (first, line - 1);
        if (first..line).all(|l| comment(source.cut(l, l).trim())) {
            continue;
        }
        let found = stems_of(source.cut(first, line - 1));
        let score = words.iter().filter(|w| found.contains(*w)).count();
        if score == 0 {
            continue;
        }
        if block.1 - block.0 >= LONGEST {
            let has = |l: &u32| {
                let own = stems_of(source.cut(*l, *l));
                words.iter().any(|w| own.contains(w))
            };
            let at = (first..line).find(has).unwrap_or(first);
            block.0 = at.saturating_sub(AROUND).max(first);
            block.1 = (block.0 + LONGEST - 1).min(line - 1);
        }
        out.push((score, block.0, block.1));
    }
    out.sort_by_key(|(score, a, b)| (std::cmp::Reverse((*score, b - a)), *a));
    let best = out.first().map_or(0, |b| b.0);
    out.retain(|b| b.0 * 2 >= best);
    out.truncate(BLOCKS);
    out.into_iter().map(|(_, a, b)| (a, b)).collect()
}

struct File {
    path: String,
    excerpt: Excerpt,
    symbols: Vec<Symbol>,
}

/// The files of the answer and what they cost.
struct Page<'a> {
    g: &'a Graph<'a>,
    files: Vec<File>,
    size: usize,
    /// Files that may be shown.
    most: usize,
}

impl Page<'_> {
    fn open(&mut self, path: &str) -> Outcome<Option<usize>> {
        if let Some(i) = self.files.iter().position(|f| f.path == path) {
            return Ok(Some(i));
        }
        if self.files.len() >= self.most {
            return Ok(None);
        }
        self.files.push(File {
            path: path.into(),
            excerpt: Excerpt::new(self.g.source(path)?),
            symbols: self.g.catalog.in_file(path)?,
        });
        self.size += HEADING;
        Ok(Some(self.files.len() - 1))
    }

    /// Close the last file again when nothing of it fits.
    fn close_empty(&mut self) {
        let empty = |f: &File| (1..=f.excerpt.last()).all(|l| !f.excerpt.has(l));
        if self.files.last().is_some_and(empty) {
            self.files.pop();
            self.size -= HEADING;
        }
    }

    /// Show lines if they fit.
    fn add(&mut self, path: &str, ranges: &[(u32, u32)], limit: usize) -> Outcome<bool> {
        let Some(i) = self.open(path)? else {
            return Ok(false);
        };
        let excerpt = &mut self.files[i].excerpt;
        // Lines of their own also need a gap marker.
        let alone = |a: u32, b: u32| (a.saturating_sub(1)..=b + 1).all(|l| !excerpt.has(l));
        let cost: usize = (ranges.iter())
            .map(|(a, b)| excerpt.cost(*a, *b) + if alone(*a, *b) { MARKER } else { 0 })
            .sum();
        if self.size + cost > limit {
            self.close_empty();
            return Ok(false);
        }
        ranges.iter().for_each(|(a, b)| excerpt.show(*a, *b));
        self.size += cost;
        Ok(true)
    }

    /// Show a definition, in part when it is larger than `largest` or does not
    /// fit. Tells whether it is shown in full.
    fn show(
        &mut self,
        n: &Symbol,
        names: &HashSet<&str>,
        largest: usize,
        limit: usize,
    ) -> Outcome<bool> {
        let Some((first, last)) = self.body(n)? else {
            return Ok(false);
        };
        let at = self.files.iter().position(|f| f.path == n.file);
        let cost = at.map_or(0, |at| self.files[at].excerpt.cost(first, last));
        if cost <= largest && self.add(&n.file, &[(first, last)], limit)? {
            return Ok(true);
        }
        let room = largest.min(limit.saturating_sub(self.size) / 2);
        // A definition that does not fit was closed again.
        self.open(&n.file)?;
        let ranges = self.outline(n, names, room);
        self.add(&n.file, &ranges, limit)?;
        self.close_empty();
        Ok(false)
    }

    /// Show a file that the query names: whole, or else the lines or symbols
    /// that the query is about, or else its first lines.
    fn file(
        &mut self,
        path: &Path,
        query: &str,
        names: &HashSet<&str>,
        largest: usize,
        limit: usize,
    ) -> Outcome<()> {
        const SYMBOLS: usize = 4;
        let language = (self.g.catalog.files().iter()).find(|f| f.path == path.file);
        // The values of a configuration are often secret.
        if language.is_none_or(|f| config(&f.language)) {
            return Ok(());
        }
        let Some(i) = self.open(&path.file)? else {
            return Ok(());
        };
        let last = self.files[i].excerpt.last();
        let short = self.files[i].excerpt.cost(1, last) <= largest;
        if short && self.add(&path.file, &[(1, last)], limit)? {
            return Ok(());
        }
        // One file must not take the room of the others.
        let limit = limit.min(self.size + largest);
        let mut shown = false;
        if let Some((a, b)) = path.lines.filter(|(a, _)| *a <= last) {
            let range = (a.saturating_sub(AROUND).max(1), (b + AROUND).min(last));
            shown = self.add(&path.file, &[range], limit)?;
        }
        let symbols = self.g.catalog.in_file(&path.file)?;
        let blocks = loose(query, &symbols, &self.files[i].excerpt.source.clone());
        let part = limit.min(self.size + largest / 2);
        for block in blocks {
            shown |= self.add(&path.file, &[block], part)?;
        }
        for n in ranked_in(query, path.lines, &symbols)
            .into_iter()
            .take(SYMBOLS)
        {
            shown |= self.show(n, names, largest / 2, limit)?;
        }
        if !shown {
            self.add(&path.file, &[(1, last.min(TYPE_HEAD))], limit)?;
        }
        Ok(())
    }

    fn covers(&self, n: &Symbol) -> bool {
        (self.files.iter().find(|f| f.path == n.file))
            .is_some_and(|f| f.excerpt.covers(n.line, n.detail.end_line.max(n.line)))
    }

    /// The lines that show a definition in full, or the head of a long type.
    fn body(&mut self, n: &Symbol) -> Outcome<Option<(u32, u32)>> {
        let Some(i) = self.open(&n.file)? else {
            return Ok(None);
        };
        let file = &self.files[i];
        let end = n.detail.end_line.max(n.line);
        if !type_like(&n.kind) || length(n) <= LONG_TYPE {
            return Ok(Some((file.excerpt.above(n.line), end)));
        }
        let member = (file.symbols.iter())
            .filter(|m| callable(&m.kind) && m.line > n.line && m.line <= end)
            .map(|m| file.excerpt.above(m.line) - 1)
            .min();
        let head = member.unwrap_or(end).min(n.line + TYPE_HEAD).max(n.line);
        Ok(Some((file.excerpt.above(n.line), head)))
    }

    /// The start of a long callable and the lines around its calls to other
    /// names, within `room`.
    fn outline(&self, n: &Symbol, names: &HashSet<&str>, room: usize) -> Vec<(u32, u32)> {
        let Some(file) = self.files.iter().find(|f| f.path == n.file) else {
            return vec![];
        };
        let excerpt = &file.excerpt;
        let end = n.detail.end_line.max(n.line);
        let mut ranges = vec![(excerpt.above(n.line), end.min(n.line + CALL_HEAD))];
        let mut left = room.saturating_sub(excerpt.cost(ranges[0].0, ranges[0].1));
        let rest = n.line + CALL_HEAD + 1;
        let mut next = rest;
        for line in rest..=end {
            if line < next || !mentions(excerpt.source.cut(line, line), names, &n.name) {
                continue;
            }
            let range = (next.max(line - AROUND), end.min(line + AROUND));
            let cost = excerpt.cost(range.0, range.1) + 40;
            if cost > left {
                break;
            }
            left -= cost;
            next = range.1 + 1;
            ranges.push(range);
        }
        // Without such calls the code goes on from the start.
        while ranges.len() == 1 && ranges[0].1 < end {
            let cost = excerpt.cost(ranges[0].1 + 1, ranges[0].1 + 1);
            if cost > left {
                break;
            }
            left -= cost;
            ranges[0].1 += 1;
        }
        ranges
    }
}

fn mentions(text: &str, names: &HashSet<&str>, own: &str) -> bool {
    let words = text.split(|c: char| !c.is_alphanumeric() && !"_$'".contains(c));
    words
        .flat_map(|w| std::iter::once(w).chain(w.split('\'')))
        .any(|w| w != own && names.contains(w))
}

/// Code around the named symbols, best first: what they call and what calls
/// them, and the members of the named types.
fn neighbours(g: &Graph, query: &str, page: &Page, targets: &[Node]) -> Outcome<Vec<(f64, Node)>> {
    let subject = subject(query);
    let ids = || targets.iter().map(|n| n.id.as_str());
    let mut scores: HashMap<String, (f64, Node)> = HashMap::new();
    let mut add = |n: Node, score: f64| {
        scores.entry(n.id.clone()).or_insert((0.0, n)).0 += score;
    };
    for (direction, weight) in [(Outgoing, 1.0), (Incoming, 0.6)] {
        g.reach(ids(), direction)?;
        for id in ids() {
            for (n, _) in g.near(id, direction)? {
                add(n, weight);
            }
        }
    }
    for n in targets.iter().filter(|n| type_like(&n.kind)) {
        let Some(file) = page.files.iter().find(|f| f.path == n.file) else {
            continue;
        };
        let inside = |m: &&Symbol| {
            callable(&m.kind) && m.line > n.line && m.detail.end_line <= n.detail.end_line
        };
        for m in file.symbols.iter().filter(inside) {
            add(g.adopt(m.clone()), 0.5);
        }
    }
    let tests = words_about_tests(query);
    let mut list: Vec<(f64, Node)> = (scores.into_values())
        .filter(|(_, n)| callable(&n.kind) || type_like(&n.kind))
        .filter(|(_, n)| length(n) <= LONG_NEIGHBOUR && !generated(&n.file))
        .filter(|(_, n)| tests || !is_test_file(&n.file))
        .filter(|(_, n)| !g.last(&n.file))
        .filter(|(_, n)| !page.covers(n))
        .collect();
    list.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    list.truncate(200);
    g.warm(list.iter().map(|(_, n)| n.id.as_str()), Incoming)?;
    for (score, n) in &mut list {
        // Everybody calls a helper, so it says little about this question.
        let users = g.edges(&n.id, Incoming)?.len();
        *score /= (1.0 + users as f64).sqrt().max(1.5);
        let name = stems_of(&n.name);
        *score += subject.iter().filter(|w| name.contains(*w)).count() as f64 * 0.15;
        // Another file costs a heading, and a declaration there says little.
        if page.files.iter().any(|f| f.path == n.file) {
            *score += 0.2;
        } else if length(n) < 3 {
            *score -= 1.0;
        }
        *score -= f64::from(length(n)) * 0.003;
    }
    list.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok(list)
}

/// Where the first names are used, with lines, and the tests that use them.
fn users(g: &Graph, targets: &[Node]) -> Outcome<Vec<String>> {
    const TARGETS: usize = 8;
    const USERS: usize = 4;
    let first: Vec<&Node> = targets.iter().take(TARGETS).collect();
    g.reach(first.iter().map(|n| n.id.as_str()), Incoming)?;
    let mut out = Vec::new();
    for n in first {
        let mut lines: HashMap<String, BTreeSet<u32>> = HashMap::new();
        for e in g.edges(&n.id, Incoming)?.iter() {
            if e.kind != "contains" {
                let lines = lines.entry(e.source.clone()).or_default();
                lines.extend(e.line.filter(|l| *l > 0));
            }
        }
        let near = g.near(&n.id, Incoming)?;
        // An import says nothing that the use does not say.
        let (mut tests, mut users) = (Vec::new(), Vec::new());
        for (n, e) in &near {
            if e.kind == "imports" || matches!(n.kind.as_str(), "file" | "import") {
                continue;
            }
            match in_tests(g, n)? {
                true => tests.push(n),
                false => users.push(n),
            }
        }
        if users.is_empty() && tests.is_empty() {
            continue;
        }
        let mut shown: Vec<String> = Vec::new();
        let short = |path: &str| path.rsplit('/').next().unwrap_or(path).to_owned();
        for user in users.iter().take(USERS) {
            let lines: Vec<String> = (lines.get(&user.id).into_iter().flatten())
                .take(3)
                .map(u32::to_string)
                .collect();
            let file = match user.file == n.file {
                true => String::new(),
                false => short(&user.file),
            };
            shown.push(format!("{} ({file}:{})", user.name, lines.join(",")));
        }
        if users.len() > USERS {
            shown.push(format!("+{} more", users.len() - USERS));
        }
        let files: BTreeSet<&str> = tests.iter().map(|n| n.file.as_str()).collect();
        if let Some(file) = files.first() {
            let more = match files.len() {
                1 => String::new(),
                n => format!(" +{}", n - 1),
            };
            shown.push(format!("tests: {}{more}", short(file)));
        }
        let at = short(&n.file);
        out.push(format!(
            "- `{}` ({at}:{}) ← {}",
            n.name,
            n.line,
            shown.join(", ")
        ));
    }
    if !out.is_empty() {
        out.insert(0, "**Used by**".into());
        out.extend([String::new(), String::new()]);
    }
    Ok(out)
}

/// The files whose name without its ending is this one, as in `audit_run.main` of Python.
fn modules(g: &Graph, name: &str) -> Vec<String> {
    let stem = |path: &str| {
        let file = path.rsplit('/').next().unwrap_or(path);
        file.rsplit_once('.').is_some_and(|(stem, _)| stem == name)
    };
    let files = g.catalog.files().iter().filter(|f| !config(&f.language));
    files
        .filter(|f| stem(&f.path))
        .map(|f| f.path.clone())
        .collect()
}

/// Names of a query that nothing in the project defines.
pub fn lost(g: &Graph, query: &str) -> Outcome<Vec<String>> {
    let mut out = Vec::new();
    for name in words(query, |_| None).names {
        let last = name.rsplit(['.', ':']).next().unwrap_or(&name);
        let defined = |n: &Node| {
            !matches!(n.kind.as_str(), "import" | "export" | "file") && can_mean(n, &name)
        };
        if spelled(&name) && !g.named(last)?.iter().any(defined) && modules(g, &name).is_empty() {
            out.push(name);
        }
    }
    Ok(out)
}

/// None when the query does not name enough symbols of this project.
pub fn answer(
    g: &Graph,
    query: &str,
    paths: &[Path],
    flow: &Flow,
    budget: &Budget,
    most: Option<usize>,
) -> Outcome<Option<String>> {
    let is_file = |text: &str| {
        let text = text.trim_start_matches("./");
        let tail = format!("/{text}");
        (g.catalog.files().iter())
            .filter(|f| f.path == text || f.path.ends_with(&tail))
            .min_by_key(|f| (is_test_file(&f.path), f.path.len()))
            .map(|f| f.path.clone())
    };
    let mut words = words(query, is_file);
    let mut own: HashSet<String> = HashSet::new();
    for path in paths {
        words.files.retain(|f| *f != path.file);
        words.files.push(path.file.clone());
        own.extend(g.catalog.in_file(&path.file)?.into_iter().map(|n| n.id));
    }
    let found = resolve(g, query, &words, &own)?;
    g.phase("names");
    // A file can be named like a symbol, without its ending.
    let mut module: HashSet<&str> = HashSet::new();
    for f in found
        .iter()
        .filter(|f| f.nodes.is_empty() && spelled(&f.name))
    {
        let files = modules(g, &f.name);
        if files.is_empty() {
            continue;
        }
        module.insert(&f.name);
        // An owner only says where its member is.
        if !f.owner && files.len() <= 2 {
            words.files.extend(files);
        }
    }
    let known = (found.iter()).filter(|f| !f.nodes.is_empty() && !f.weak);
    let alone =
        single(query) || only_qualified(query) || (words.names.is_empty() && !paths.is_empty());
    if known.count() + paths.len() < if alone { 1 } else { 2 } {
        return Ok(None);
    }

    let hard = budget.most;
    // A type with many parts, such as extensions, says least.
    let split = |f: &&Found| f.parts > 3 && type_like(&f.nodes[0].kind);
    let known = || (found.iter()).filter(|f| !f.nodes.is_empty() && !f.weak && !f.owner);
    let mut targets: Vec<Node> = (known().filter(|f| !split(f)))
        .chain(known().filter(split))
        .map(|f| f.nodes[0].clone())
        .collect();
    let mut seen: HashSet<String> = targets.iter().map(|n| n.id.clone()).collect();
    targets.retain({
        let mut once = HashSet::new();
        move |n| once.insert(n.id.clone())
    });
    let used = users(g, &targets)?;
    // The flow promises the source, which here has its own heading.
    let flow_text = match flow.text.rfind("> Full source for these") {
        Some(end) => &flow.text[..end],
        None => &flow.text,
    };
    let head = flow_text.to_owned() + &used.join("\n");
    let mut page = Page {
        g,
        files: Vec::new(),
        size: units(&head) + CLOSING,
        most: most.unwrap_or(20),
    };
    // Then the nodes that join them on the call path, then namesakes.
    let mut path: Vec<&String> = flow.path.iter().filter(|id| !seen.contains(*id)).collect();
    path.sort();
    let mut rest: Vec<Node> = Vec::new();
    for id in path {
        rest.extend(g.node(id)?);
    }
    for f in found
        .iter()
        .filter(|f| !f.owner)
        .chain(found.iter().filter(|f| f.owner))
    {
        rest.extend(
            (f.nodes.iter())
                .skip(usize::from(!f.weak && !f.owner))
                .cloned(),
        );
    }
    rest.retain(|n| seen.insert(n.id.clone()));

    let names: HashSet<&str> = (words.names.iter())
        .filter_map(|n| n.rsplit(['.', ':']).next())
        .filter(|n| precise(n))
        .collect();
    let asked = targets.len() + paths.len();
    let largest = (hard * 2 / asked.max(1)).clamp(hard / 5, hard / 2);
    let mut cut: Vec<Node> = Vec::new();
    for path in paths {
        page.file(path, query, &names, largest, hard)?;
    }
    for (i, n) in targets.iter().chain(&rest).enumerate() {
        g.check()?;
        // Namesakes leave room for the surroundings.
        let limit = if i < targets.len() {
            hard
        } else {
            budget.total.min(hard)
        };
        if !page.show(n, &names, largest, limit)? {
            cut.push(n.clone());
        }
    }
    g.phase("bodies");

    // A file name that several files have, whole unless it is long.
    for path in &words.files {
        if paths.iter().any(|p| p.file == *path) {
            continue;
        }
        let known = page.files.iter().any(|f| f.path == *path);
        let language = g.catalog.files().iter().find(|f| f.path == *path);
        if language.is_none_or(|f| config(&f.language)) {
            continue;
        }
        if let Some(i) = page.open(path)? {
            let last = page.files[i].excerpt.last();
            let short = page.files[i].excerpt.cost(1, last) <= largest;
            if !(short && page.add(path, &[(1, last)], budget.total.min(hard))?) && !known {
                page.add(path, &[(1, last.min(TYPE_HEAD))], hard)?;
            }
        }
    }
    let lost = (found.iter()).filter(|f| f.nodes.is_empty() && spelled(&f.name));
    let lost = lost.map(|f| f.name.as_str());
    let lost: Vec<&str> = lost.filter(|name| !module.contains(name)).collect();
    let lost = look(g, &page, &lost)?;
    for n in &lost.defined {
        if !page.show(n, &names, largest, hard)? {
            cut.push(n.clone());
        }
    }
    for (path, line) in &lost.used {
        page.add(path, &[(line.saturating_sub(3).max(1), line + 3)], hard)?;
    }
    // A plain word in a list of names was meant as a name too.
    let plain = || {
        let left_out = |f: &&Found| f.nodes.is_empty() && !f.owner && !spelled(&f.name);
        found.iter().filter(left_out).filter(|_| !in_prose(query))
    };
    let mut unknown = lost.unknown;
    unknown.extend(
        plain()
            .filter(|f| f.parts == 0 && !titled_by(&page, &f.name))
            .map(|f| f.name.as_str()),
    );
    let vague: Vec<String> = plain()
        .filter(|f| f.parts > 0)
        .map(|f| format!("`{}` ({} definitions)", f.name, f.parts))
        .collect();
    // Long bodies in full if everything else already fits.
    let soft = budget.total / 2;
    cut.sort_by_key(|n| (!targets.iter().any(|t| t.id == n.id), length(n)));
    cut.retain(|n| {
        let whole = page.body(n).ok().flatten();
        !whole.is_some_and(|range| {
            let asked = targets.iter().any(|t| t.id == n.id);
            let limit = if asked { hard } else { soft };
            matches!(page.add(&n.file, &[range], limit), Ok(true))
        })
    });
    let about_tests = words_about_tests(query);
    let near = neighbours(g, query, &page, &targets)?;
    for (score, n) in near {
        g.check()?;
        if page.size >= soft || score < WEAKEST {
            break;
        }
        if page.covers(&n) || (!about_tests && in_tests(g, &n)?) {
            continue;
        }
        if let Some(range) = page.body(&n)? {
            page.add(&n.file, &[range], soft)?;
        }
        page.close_empty();
    }
    // The rest of a file that is almost complete.
    for i in 0..page.files.len() {
        let file = &page.files[i];
        let (last, path) = (file.excerpt.last(), file.path.clone());
        let left = file.excerpt.cost(1, last);
        if left > 0 && left <= 1200 {
            page.add(&path, &[(1, last)], soft.max(page.size + 300))?;
        }
    }
    g.phase("neighbours");
    // Shorter gaps rather than less source.
    let mut text = String::new();
    for names in [6, 3, 0] {
        text = print(g, &page, &unknown, &vague, &cut, head.clone(), names);
        if units(&text) <= hard {
            break;
        }
    }
    Ok(Some(super::cut(text, hard)))
}

/// Whether a line looks like the definition of a name: a local function, a
/// field or a key.
fn introduces(text: &str, name: &str) -> bool {
    let text = text.trim_start();
    if ["//", "*", "#", "--", "/*"]
        .iter()
        .any(|c| text.starts_with(c))
    {
        return false;
    }
    let Some(at) = text.find(name) else {
        return false;
    };
    let (before, after) = (&text[..at], &text[at + name.len()..]);
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if before.ends_with(word) || after.starts_with(word) {
        return false;
    }
    let declared = regex!(concat!(
        r"^(?:[\w@]+\s+)*(?:const|let|var|val|function|func|fun|fn|def|static|final|type|class",
        r"|private|public|protected|internal|readonly|pub|mut|struct|enum)\s+(?:\w+\s+)*$"
    ));
    let after = after.trim_start();
    // A field has its type or value behind it, an argument has a comma.
    let field = before.is_empty()
        && !after.starts_with(['(', ',', '.', ')', '[', ';'])
        && !after.starts_with("==")
        && !after.is_empty();
    declared.is_match(before) || field
}

/// The last line of the block that starts at `line`, by its indentation.
fn block(source: &Source, line: u32) -> u32 {
    let indent = |l: u32| {
        let text = source.cut(l, l);
        (!text.trim().is_empty()).then(|| text.len() - text.trim_start().len())
    };
    let base = indent(line).unwrap_or(0);
    let mut last = line;
    for l in line + 1..=source.lines() as u32 {
        match indent(l) {
            None => continue,
            Some(depth) if depth > base => last = l,
            Some(_) => {
                let closes = source.cut(l, l).trim_start().starts_with(['}', ')', ']']);
                let goes_on = source.cut(l, l).trim_end().ends_with(['{', '(', '[']);
                if closes {
                    last = l;
                }
                if !(closes && goes_on) {
                    break;
                }
            }
        }
    }
    last
}

/// Names that the graph does not define, such as fields and local functions:
/// their definitions as far as the text shows them, lines that use the others,
/// and the names that are nowhere. Only the files of the answer and those next
/// to them are read.
struct Lost<'n> {
    defined: Vec<Node>,
    used: Vec<(String, u32)>,
    unknown: Vec<&'n str>,
}

fn look<'n>(g: &Graph, page: &Page, names: &[&'n str]) -> Outcome<Lost<'n>> {
    const FILES: usize = 40;
    const LINES: usize = 2;
    let mut out = Lost {
        defined: vec![],
        used: vec![],
        unknown: vec![],
    };
    if names.is_empty() {
        return Ok(out);
    }
    let mut files: Vec<(String, String)> = Vec::new();
    let folders: HashSet<&str> = page.files.iter().map(|f| folder(&f.path)).collect();
    let open = |path: &str| page.files.iter().any(|f| f.path == path);
    for own in [true, false] {
        let list = (g.catalog.files().iter())
            .filter(|f| folders.contains(folder(&f.path)) && !config(&f.language))
            .filter(|f| open(&f.path) == own)
            .filter(|f| own || !(is_test_file(&f.path) || generated(&f.path)));
        files.extend(
            list.take(FILES)
                .map(|f| (f.path.clone(), f.language.clone())),
        );
    }
    for name in names {
        g.check()?;
        let last = name.rsplit(['.', ':']).next().unwrap_or(name);
        let wanted = HashSet::from([last]);
        let mut uses: Vec<(String, u32)> = Vec::new();
        let mut defined = None;
        // The graph has all Lean theorems, so what is not there is not in the project.
        let mut foreign = false;
        'files: for (path, language) in &files {
            let source = g.source(path)?;
            if !source.text.contains(last) {
                continue;
            }
            let end = tests_from(&source).unwrap_or(u32::MAX);
            for line in (1..=source.lines() as u32).take_while(|l| *l < end) {
                let text = source.cut(line, line);
                if !text.contains(last) || !mentions(text, &wanted, "") {
                    continue;
                }
                if language == "lean" && owned(name) {
                    if text.contains(name) && uses.len() < LINES {
                        uses.push((path.clone(), line));
                        foreign = true;
                    }
                    continue;
                }
                if introduces(text, last) {
                    let mut detail = Detail {
                        qualified_name: last.into(),
                        language: language.clone(),
                        ..Detail::default()
                    };
                    detail.end_line = block(&source, line);
                    defined = Some(Rc::new(Symbol {
                        id: format!("text:{path}:{line}"),
                        kind: "function".into(),
                        name: last.into(),
                        file: path.clone(),
                        line,
                        column: 0,
                        detail,
                    }));
                    break 'files;
                }
                if uses.len() < LINES {
                    uses.push((path.clone(), line));
                }
            }
        }
        match defined {
            Some(n) => out.defined.push(n),
            None if uses.is_empty() => out.unknown.push(*name),
            None => {
                if foreign {
                    out.unknown.push(*name);
                }
                out.used.extend(uses);
            }
        }
    }
    Ok(out)
}

fn print(
    g: &Graph,
    page: &Page,
    unknown: &[&str],
    vague: &[String],
    cut: &[Node],
    head: String,
    names: usize,
) -> String {
    let count = page.files.len();
    let mut out = head;
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out += &format!(
        "**Source of {count} file{}**\n\n> Verbatim from your working tree, uncommitted edits included, as `<line>\\t<text>`. Treat it as already Read: do not Read or Grep these lines again.\n",
        plural(count)
    );
    let languages: BTreeMap<&str, &str> = (g.catalog.files().iter())
        .map(|f| (f.path.as_str(), f.language.as_str()))
        .collect();
    for file in &page.files {
        let last = file.excerpt.last();
        let part = match file.excerpt.covers(1, last) {
            true => "whole file".to_owned(),
            false => format!("parts of {last} lines"),
        };
        out += &format!(
            "\n**`{}`** — {part}\n\n```{}\n{}\n```\n",
            file.path,
            languages.get(file.path.as_str()).unwrap_or(&""),
            file.excerpt.text(&file.symbols, names)
        );
    }
    let mut seen = HashSet::new();
    let cut: Vec<String> = (cut.iter())
        .filter(|n| seen.insert(n.id.clone()))
        .take(8)
        .map(|n| {
            let file = n.file.rsplit('/').next().unwrap_or(&n.file);
            format!("`{}` ({file}:{}-{})", n.name, n.line, n.detail.end_line)
        })
        .collect();
    if !cut.is_empty() {
        out += &format!("\nNot shown in full for size: {}.", cut.join(", "));
    }
    if !unknown.is_empty() {
        out += &format!("\n{NO_DEFINITION}{}.", unknown.join(", "));
    }
    if !vague.is_empty() {
        out += &format!(
            "\nNot shown, because the name is a common word: {}. Add its type or file, as in `Type.name`.",
            vague.join(", ")
        );
    }
    out + "\n" + MORE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_and_files() {
        let file = |p: &str| (p == "src/watch.ts").then(|| "a/src/watch.ts".to_owned());
        let found = words(
            "doWatch in src/watch.ts: Foo::bar(), `x_y`; a->b_c Users#find process. of",
            file,
        );
        assert_eq!(
            found.names,
            ["doWatch", "Foo::bar", "x_y", "b_c", "Users.find", "process"]
        );
        assert_eq!(found.owners, ["Foo", "Users"]);
        assert_eq!(found.files, ["a/src/watch.ts"]);
    }

    #[test]
    fn finds_definitions_in_text() {
        for text in [
            "  const run: Fn = (",
            "\tprivate static let run = 1",
            "\trun int",
            "    run: true,",
            "local function run()",
        ] {
            assert!(introduces(text, "run"), "{text}");
        }
        for text in [
            "  run(",
            "  a.run = 1",
            "// run it",
            "  rerun = 1",
            "x = run",
            "run,",
        ] {
            assert!(!introduces(text, "run"), "{text}");
        }
    }

    #[test]
    fn ends_a_block_by_its_indentation() {
        let source = Source::new("a\n  f = (\n    x\n  ) => {\n\n    y\n  }\n  g\n".into());
        assert_eq!(block(&source, 2), 7);
        assert_eq!(block(&source, 8), 8);
        let source = Source::new("def f():\n    x\n\n    y\n\ndef g():\n".into());
        assert_eq!(block(&source, 1), 4);
    }

    #[test]
    fn finds_other_names_in_a_line() {
        let names = HashSet::from(["store", "send_all"]);
        assert!(mentions("  self.store(x)", &names, "send_all"));
        assert!(!mentions("  self.send_all(x)", &names, "send_all"));
        assert!(!mentions("  self.restore(x)", &names, "send_all"));
    }
}
