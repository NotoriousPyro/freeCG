// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Source text of one file, whole or in part.
use super::{
    super::tools::{self, units, Outcome},
    budget::Budget,
    excerpt::Excerpt,
    flow::Flow,
    graph::{callable, inherits, Graph, Node, Source},
    rank::Ranked,
    text::space,
};
use freecg_contracts::Direction::{Incoming, Outgoing};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    rc::Rc,
};

const GAP: &str = "\n\n... (gap) ...\n\n";
/// A type with this many implementations makes them interchangeable.
const MIN_SIBLINGS: usize = 3;
const PADDING: u32 = 3;
/// A longer method on the path is cut to the lines around its next call.
const LONG: u32 = 200;
const WINDOW: u32 = 28;
/// The least importance of an entry point, a named symbol or its neighbour.
const KEY: u32 = 3;

pub struct Section {
    /// Text after the path in the heading.
    pub heading: String,
    pub body: String,
    /// Key symbols that did not fit.
    pub missed: Vec<String>,
}

pub struct Files<'a> {
    pub g: &'a Graph<'a>,
    pub ranked: &'a Ranked,
    pub flow: &'a Flow,
    /// Callers and callees added next to the entry points.
    pub glue: &'a HashSet<String>,
    pub budget: &'a Budget,
    /// Lines outside of all symbols that fit the query, by file.
    pub loose: &'a HashMap<String, Vec<(u32, u32)>>,
}

fn numbered(text: &str, first: u32) -> String {
    tools::numbered(&text.split('\n').collect::<Vec<_>>(), first as usize)
}

fn listed(n: &&Node) -> bool {
    !matches!(n.kind.as_str(), "import" | "export")
}

/// Distinct names in order.
fn distinct(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names.filter(|n| seen.insert(n.clone())).collect()
}

fn heading(names: &[String], most: usize) -> String {
    let shown = names[..names.len().min(most)].join(", ");
    match names.len().saturating_sub(most) {
        0 => shown,
        n => format!("{shown}, +{n} more"),
    }
}

#[derive(Clone)]
struct Range {
    start: u32,
    end: u32,
    name: String,
    importance: u32,
    spine: bool,
    call: Option<u32>,
}

struct Cluster {
    start: u32,
    end: u32,
    names: Vec<String>,
    /// Entry points and named symbols with their lines.
    key: Vec<(String, u32)>,
    score: u32,
    importance: u32,
    spine: bool,
    call: Option<u32>,
}

impl Cluster {
    fn span(&self) -> u32 {
        // Broken line numbers can give a negative span. It must not wrap.
        (self.end + 1).saturating_sub(self.start)
    }

    /// The lines to show. A long method on the path is cut to its start and
    /// the lines around its next call.
    fn lines(&self) -> Vec<(u32, u32)> {
        if let Some(call) = self.call.filter(|_| self.spine && self.span() > LONG) {
            let first = self.start.max(call.saturating_sub(WINDOW));
            let window = (first, self.end.min(call + WINDOW));
            let head = (self.start + 4).min(first.saturating_sub(2));
            if head < self.start {
                return vec![window];
            }
            return vec![(self.start, head), window];
        }
        let first = self.start.saturating_sub(PADDING).max(1);
        vec![(first, self.end + PADDING)]
    }

    fn text(&self, source: &Source) -> String {
        let parts = self.lines();
        let parts = parts.iter().map(|(a, b)| numbered(source.cut(*a, *b), *a));
        parts.collect::<Vec<_>>().join(GAP)
    }
}

/// Joining close symbols can join most of a file. Rebuild such a group from the
/// symbols that matter, without what only surrounds or refers to them.
fn divide(ranges: &[Range], large: impl Fn(&Cluster) -> bool, gap: u32) -> Vec<Cluster> {
    let mut out = Vec::new();
    for c in cluster(ranges.to_vec(), gap) {
        if c.spine || !large(&c) {
            out.push(c);
            continue;
        }
        let inside: Vec<&Range> = (ranges.iter())
            .filter(|r| r.start >= c.start && r.end <= c.end && r.importance >= KEY)
            .collect();
        let kept: Vec<Range> = (inside.iter())
            .filter(|r| {
                let around = |o: &&&Range| o.start > r.start && o.end <= r.end;
                let alone = cluster(vec![(**r).clone()], 0).remove(0);
                !(large(&alone) && inside.iter().any(|o| around(&o)))
            })
            .map(|r| (*r).clone())
            .collect();
        if kept.is_empty() {
            out.push(c);
        } else {
            out.extend(cluster(kept, 0));
        }
    }
    out
}

fn cluster(ranges: Vec<Range>, gap: u32) -> Vec<Cluster> {
    let mut out: Vec<Cluster> = Vec::new();
    for r in ranges {
        let name = r.name.split('(').next().unwrap_or(&r.name);
        let key = (r.importance > KEY * 2).then(|| (name.to_owned(), r.start));
        match out.last_mut().filter(|c| r.start <= c.end + gap) {
            Some(c) => {
                c.end = c.end.max(r.end);
                c.key.extend(key);
                c.names.push(r.name);
                c.score += r.importance;
                c.importance = c.importance.max(r.importance);
                c.spine |= r.spine;
                c.call = c.call.or(r.call);
            }
            None => out.push(Cluster {
                start: r.start,
                end: r.end,
                key: key.into_iter().collect(),
                names: vec![r.name],
                score: r.importance,
                importance: r.importance,
                spine: r.spine,
                call: r.call,
            }),
        }
    }
    out
}

impl Files<'_> {
    /// Implementations of one type among many. One of them is enough in full.
    fn sibling(&self, nodes: &[Node]) -> Outcome<bool> {
        self.g.warm(nodes.iter().map(|n| n.id.as_str()), Outgoing)?;
        let mut parents = Vec::new();
        for n in nodes {
            let edges = self.g.edges(&n.id, Outgoing)?;
            parents.extend(
                edges
                    .iter()
                    .filter(|e| inherits(e))
                    .map(|e| e.target.clone()),
            );
        }
        self.many(parents.iter().map(String::as_str))
    }

    /// Whether any of these types has several implementations.
    fn many<'i>(&self, ids: impl Iterator<Item = &'i str> + Clone) -> Outcome<bool> {
        self.g.warm(ids.clone(), Incoming)?;
        for id in ids {
            let edges = self.g.edges(id, Incoming)?;
            if edges.iter().filter(|e| inherits(e)).count() >= MIN_SIBLINGS {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Bodies of the methods that matter and signatures of the rest, for a
    /// file with much redundant code. None when the file has another shape.
    pub fn focused(&self, nodes: &[Node], source: &Source) -> Outcome<Option<Section>> {
        let Flow { path, unique, .. } = self.flow;
        if path.is_empty() {
            return Ok(None);
        }
        let body = |n: &Node| source.cut(n.line, n.detail.end_line);
        let types = nodes.iter().filter(|n| {
            matches!(
                n.kind.as_str(),
                "class" | "interface" | "struct" | "trait" | "protocol" | "type_alias"
            )
        });
        let family = self.many(types.map(|n| n.id.as_str()))?;
        let central = if nodes.iter().any(|n| path.contains(&n.id)) {
            let wanted =
                |n: &&Node| callable(&n.kind) && (path.contains(&n.id) || unique.contains(&n.id));
            let size: usize = nodes.iter().filter(wanted).map(|n| units(body(n))).sum();
            size > self.budget.per_file
                && nodes.iter().filter(wanted).any(|n| !path.contains(&n.id))
        } else {
            let spared = !family && nodes.iter().any(|n| unique.contains(&n.id));
            !spared && self.sibling(nodes)?
        };
        if !central {
            return Ok(None);
        }

        let mut symbols: Vec<&Node> = nodes.iter().filter(listed).filter(|n| n.line > 0).collect();
        symbols.sort_by_key(|n| n.line);
        let named: HashSet<&String> = self.flow.named.iter().collect();
        let priority = |n: &Node| match () {
            _ if !callable(&n.kind) => None,
            _ if path.contains(&n.id) => Some(0),
            _ if unique.contains(&n.id) => Some(1),
            _ if family && named.contains(&n.id) => Some(2),
            _ => None,
        };
        let mut wanted: Vec<(u8, &Node)> = (symbols.iter())
            .filter(|n| n.detail.end_line >= n.line)
            .filter_map(|n| Some((priority(n)?, *n)))
            .collect();
        wanted.sort_by_key(|(p, _)| *p);
        let mut full: HashSet<&str> = HashSet::new();
        let mut size = 0;
        for (_, n) in wanted {
            let more = units(body(n));
            if full.is_empty() || size + more <= self.budget.per_file * 3 / 2 {
                full.insert(&n.id);
                size += more;
            }
        }

        let mut lines = Vec::new();
        let (mut covered, mut signatures, mut dropped) = (0, 0, 0);
        for n in symbols {
            if n.line <= covered {
                continue;
            }
            if full.contains(n.id.as_str()) {
                lines.push(numbered(body(n), n.line));
                covered = n.detail.end_line;
                continue;
            }
            // The first line can be a decorator.
            let line = (n.line..n.line + 4)
                .find(|l| source.cut(*l, *l).contains(&n.name))
                .unwrap_or(n.line);
            if line <= covered {
                continue;
            }
            if signatures >= 12.max(self.budget.names * 2) {
                dropped += 1;
                continue;
            }
            let text = source.cut(line, line);
            if !text.trim_matches(space).is_empty() {
                lines.push(format!("{line}\t{text}"));
                signatures += 1;
            }
        }
        if dropped > 0 {
            lines.push(format!("… +{dropped} more (signatures elided)"));
        }
        if lines.is_empty() {
            return Ok(None);
        }
        let mut names = distinct(nodes.iter().filter(listed).map(|n| n.name.clone()));
        names.truncate(self.budget.names);
        let tag = if full.is_empty() {
            "skeleton (signatures only — freecg_explore a name for its full body; do NOT Read)"
        } else {
            "focused (the methods you named in full, the rest as signatures — freecg_explore a signature by name for its body; do NOT Read)"
        };
        Ok(Some(Section {
            heading: format!("{} · {tag}", names.join(", ")),
            body: lines.join("\n"),
            missed: vec![],
        }))
    }

    pub fn whole(&self, nodes: &[Node], source: &Source) -> Section {
        let names = nodes.iter().filter(listed);
        let names = distinct(names.map(|n| format!("{}({})", n.name, n.shown_kind())));
        Section {
            heading: heading(&names, self.budget.names),
            body: numbered(source.text.trim_end_matches('\n'), 1),
            missed: vec![],
        }
    }

    fn ranges(&self, file: &str, nodes: &[Node], source: &Source) -> Outcome<Vec<Range>> {
        let placed = |n: &Node| n.line > 0 && n.detail.end_line > 0;
        let mut seen: HashSet<&str> = HashSet::new();
        let mut shown: Vec<Node> = (nodes.iter())
            .filter(|n| placed(n) && seen.insert(&n.id))
            .cloned()
            .collect();
        // The search can miss a definition that the query names.
        for id in &self.flow.named {
            if !seen.contains(id.as_str()) {
                shown.extend(self.g.node(id)?.filter(|n| n.file == file && placed(n)));
            }
        }
        let named: HashSet<&String> = self.flow.named.iter().collect();
        let mut ranges: Vec<Range> = shown
            .iter()
            .filter(|n| {
                // A container over most of the file would join everything.
                let container = matches!(
                    n.kind.as_str(),
                    "file"
                        | "module"
                        | "class"
                        | "struct"
                        | "interface"
                        | "enum"
                        | "namespace"
                        | "protocol"
                        | "trait"
                        | "component"
                );
                let span = i64::from(n.detail.end_line) - i64::from(n.line) + 1;
                !(container && span * 2 > source.lines() as i64)
            })
            .map(|n| Range {
                start: n.line,
                end: n.detail.end_line,
                name: format!("{}({})", n.name, n.shown_kind()),
                importance: match &n.id {
                    id if self.ranked.entries.contains(id) => 10,
                    id if named.contains(id) => 9,
                    id if self.glue.contains(id) => 6,
                    id if self.ranked.connected.contains(id) => 3,
                    _ => 1,
                },
                spine: self.flow.path.contains(&n.id),
                call: self.flow.calls.get(&n.id).copied(),
            })
            .collect();
        // References can sit outside any symbol, for example in a template.
        let mut lines: HashSet<(u32, String)> = HashSet::new();
        self.g.warm(nodes.iter().map(|n| n.id.as_str()), Outgoing)?;
        for n in nodes {
            for e in self.g.edges(&n.id, Outgoing)?.iter() {
                let Some(line) = e.line.filter(|l| *l > 0 && e.kind != "contains") else {
                    continue;
                };
                if lines.insert((line, e.target.clone())) {
                    ranges.push(Range {
                        start: line,
                        end: line,
                        // Only definitions are named in the heading.
                        name: String::new(),
                        importance: 2,
                        spine: false,
                        call: None,
                    });
                }
            }
        }
        ranges.sort_by_key(|r| r.start);
        Ok(ranges)
    }

    /// The best groups of nearby symbols that fit. `left` is the rest of the
    /// total budget. The flag tells whether a group was left out.
    pub fn parts(
        &self,
        file: &str,
        nodes: &[Node],
        source: &Rc<Source>,
        left: usize,
        limit: usize,
        divided: bool,
    ) -> Outcome<Option<(Section, bool)>> {
        let budget = limit.min(left);
        let large = |c: &Cluster| units(&c.text(source)) > budget;
        let ranges = self.ranges(file, nodes, source)?;
        let mut clusters = match divided {
            true => divide(&ranges, large, self.budget.gap),
            false => cluster(ranges, self.budget.gap),
        };
        // On their own, so that no neighbour takes their room.
        for (start, end) in self.loose.get(file).into_iter().flatten() {
            clusters.push(Cluster {
                start: *start,
                end: *end,
                names: vec![],
                key: vec![],
                score: 1,
                importance: 11,
                spine: false,
                call: None,
            });
        }
        if clusters.is_empty() {
            return Ok(None);
        }
        let mut order: Vec<usize> = (0..clusters.len()).collect();
        let density = |c: &Cluster| f64::from(c.score) / f64::from(c.span());
        order.sort_by(|a, b| {
            let (a, b) = (&clusters[*a], &clusters[*b]);
            (b.spine.cmp(&a.spine))
                .then(b.importance.cmp(&a.importance))
                .then(density(b).total_cmp(&density(a)))
                .then(b.score.cmp(&a.score))
                .then(a.span().cmp(&b.span()))
        });
        // The call path may take more, since it is the answer.
        let ceiling = (self.budget.per_file * 5 / 2).min(left);
        let mut chosen: HashMap<usize, Vec<(u32, u32)>> = HashMap::new();
        let mut size = 0;
        for i in order {
            let mut text = clusters[i].text(source);
            let mut lines = clusters[i].lines();
            if divided && chosen.is_empty() && !clusters[i].spine && units(&text) > limit {
                // One long symbol. Its start says the most.
                let kept = tools::prefix(&text, limit);
                let end = kept.rfind('\n').unwrap_or(kept.len());
                text.truncate(end);
                lines[0].1 = lines[0].0 + text.matches('\n').count() as u32;
            }
            let gap = if chosen.is_empty() { 0 } else { units(GAP) };
            let more = units(&text) + gap;
            let limit = if clusters[i].spine {
                ceiling.max(budget)
            } else {
                budget
            };
            if chosen.is_empty() || size + more <= limit {
                chosen.insert(i, lines);
                size += more;
            }
        }
        let mut excerpt = Excerpt::new(source.clone());
        let mut shown = 0;
        let mut missed = Vec::new();
        let mut counts: Vec<(&String, usize)> = Vec::new();
        let mut at: HashMap<&String, usize> = HashMap::new();
        for (i, c) in clusters.iter().enumerate() {
            let Some(lines) = chosen.remove(&i) else {
                let key = c.key.iter();
                missed.extend(key.map(|(name, line)| format!("`{name}` ({file}:{line})")));
                continue;
            };
            lines.iter().for_each(|(a, b)| excerpt.show(*a, *b));
            shown += 1;
            for name in c.names.iter().filter(|n| !n.is_empty()) {
                let i = *at.entry(name).or_insert_with(|| {
                    counts.push((name, 0));
                    counts.len() - 1
                });
                counts[i].1 += 1;
            }
        }
        counts.sort_by_key(|(_, count)| Reverse(*count));
        let names: Vec<String> = counts.into_iter().map(|(n, _)| n.clone()).collect();
        let section = Section {
            heading: heading(&names, self.budget.names),
            body: excerpt.text(&self.g.catalog.in_file(file)?, 6),
            missed,
        };
        Ok(Some((section, shown < clusters.len())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(start: u32, end: u32) -> Range {
        Range {
            start,
            end,
            name: format!("n{start}"),
            importance: 1,
            spine: false,
            call: None,
        }
    }

    #[test]
    fn joins_near_symbols() {
        let found = cluster(
            vec![range(1, 5), range(3, 4), range(12, 13), range(30, 31)],
            7,
        );
        let spans: Vec<_> = found.iter().map(|c| (c.start, c.end, c.score)).collect();
        assert_eq!(spans, [(1, 13, 3), (30, 31, 1)]);
    }

    #[test]
    fn divides_a_large_group_into_its_key_symbols() {
        let mut ranges = vec![range(1, 90), range(5, 20), range(22, 23), range(40, 60)];
        for i in [0, 1, 3] {
            ranges[i].importance = KEY;
        }
        let spans = |large: u32| -> Vec<_> {
            (divide(&ranges, |c| c.span() > large, 7).iter())
                .map(|c| (c.start, c.end))
                .collect()
        };
        assert_eq!(spans(90), [(1, 90)]);
        assert_eq!(spans(50), [(5, 20), (40, 60)]);
        // Without a key symbol the group stays whole.
        let plain = vec![range(1, 50), range(2, 9)];
        assert_eq!(divide(&plain, |_| true, 7).len(), 1);
    }

    #[test]
    fn cuts_a_long_method_to_its_call() {
        let text: Vec<String> = (1..=400).map(|i| format!("l{i}")).collect();
        let source = Source::new(text.join("\n"));
        let mut c = cluster(vec![range(10, 390)], 0).remove(0);
        assert!(c.text(&source).starts_with("7\tl7\n"));
        assert!(c.text(&source).ends_with("393\tl393"));
        (c.spine, c.call) = (true, Some(200));
        let text = c.text(&source);
        assert!(text.starts_with("10\tl10\n") && text.contains("14\tl14\n\n... (gap)"));
        assert!(text.contains("\n172\tl172\n") && text.ends_with("\n228\tl228"));
        c.call = Some(20);
        assert!(c.text(&source).starts_with("10\tl10\n") && c.text(&source).ends_with("48\tl48"));
    }
}
