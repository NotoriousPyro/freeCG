// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The longest call path among the symbols a query names.
use super::{
    super::tools::{dynamic, Outcome},
    boundaries,
    graph::{callable, Graph, Link, Node, Nodes},
    seeds::{precise, ON_TOPIC},
    text::tokens,
};
use freecg_contracts::Direction::{Incoming, Outgoing};
use freecg_overlay::catalog::Topic;
use std::collections::{HashMap, HashSet};

const MAX_HOPS: usize = 7;
const MAX_VISITED: usize = 1500;
/// Unnamed nodes in a row that a path may cross.
const MAX_BRIDGE: usize = 1;
/// Fewer definitions of one name are overloads, not an interface.
const MIN_FAMILY: usize = 8;

#[derive(Default)]
pub struct Flow {
    pub text: String,
    pub path: HashSet<String>,
    /// In query order.
    pub named: Vec<String>,
    /// Named symbols with at most three definitions.
    pub unique: HashSet<String>,
    /// The line where each path node calls the next.
    pub calls: HashMap<String, u32>,
}

struct Token {
    text: String,
    family: Vec<Node>,
    kept: Vec<String>,
}

struct Named {
    tokens: Vec<Token>,
    nodes: Nodes,
    /// Constants and fields with a synthesized edge, such as Redux thunks.
    data: Nodes,
    unique: HashSet<String>,
}

fn synthesized(e: &Link) -> bool {
    e.provenance.as_deref() == Some("heuristic")
}

fn both(g: &Graph, id: &str) -> Outcome<Vec<(Node, Link)>> {
    let mut near = g.near(id, Incoming)?;
    near.extend(g.near(id, Outgoing)?);
    Ok(near)
}

fn resolve(g: &Graph, tokens: Vec<String>, topic: Option<&Topic>) -> Outcome<Named> {
    let lower: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    let segments = |name: &str| -> Vec<String> {
        (name.split("::").flat_map(|s| s.split('.')))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let pool: HashSet<String> = lower.iter().flat_map(|t| segments(t)).collect();
    let mut out = Named {
        tokens: Vec::new(),
        nodes: Nodes::default(),
        data: Nodes::default(),
        unique: HashSet::new(),
    };
    for text in tokens {
        // An English word can be the name of anything.
        let hits = match topic {
            Some(topic) if !precise(&text) => {
                let mut hits = g.named(&text)?;
                hits.retain(|n| topic.score(&n.file) >= ON_TOPIC);
                hits.into()
            }
            _ => g.definitions(&text)?,
        };
        let family: Vec<Node> = hits.iter().filter(|n| callable(&n.kind)).cloned().collect();
        let specific = family.len() <= 3;
        // A common name counts only where its container is named as well.
        let kept: Vec<Node> = (family.iter())
            .filter(|n| {
                let parts = segments(&n.detail.qualified_name.to_lowercase());
                specific || (parts.len() >= 2 && pool.contains(&parts[parts.len() - 2]))
            })
            .take(6)
            .cloned()
            .collect();
        for n in &kept {
            out.nodes.insert(n);
            if specific {
                out.unique.insert(n.id.clone());
            }
        }
        out.tokens.push(Token {
            text,
            family,
            kept: kept.iter().map(|n| n.id.clone()).collect(),
        });
        let mut added = 0;
        for n in hits.iter() {
            if out.data.len() >= 12 || added >= 4 {
                break;
            }
            let data = matches!(
                n.kind.as_str(),
                "constant" | "variable" | "field" | "property"
            );
            if data
                && !out.data.contains(&n.id)
                && both(g, &n.id)?.iter().any(|(_, e)| synthesized(e))
            {
                out.data.insert(n);
                added += 1;
            }
        }
        if out.nodes.len() > 40 {
            break;
        }
    }
    Ok(out)
}

type Step = (Node, Option<Link>);

struct Walk {
    seed: String,
    /// How each node was reached.
    parent: HashMap<String, (Option<String>, Step)>,
    /// Node, depth and unnamed nodes in a row before it.
    wave: Vec<(String, usize, usize)>,
    end: Option<String>,
    depth: usize,
}

impl Walk {
    fn visit(&mut self, id: &str, depth: usize, named: &Nodes) {
        if id != self.seed && named.contains(id) && depth > self.depth {
            self.end = Some(id.into());
            self.depth = depth;
        }
    }
}

/// Walk from the first eight symbols at once, so that each level is one read.
fn longest(g: &Graph, named: &Nodes) -> Outcome<Vec<Step>> {
    let mut walks: Vec<Walk> = (named.iter().take(8))
        .map(|n| Walk {
            seed: n.id.clone(),
            parent: HashMap::from([(n.id.clone(), (None, (n.clone(), None)))]),
            wave: vec![(n.id.clone(), 0, 0)],
            end: None,
            depth: 0,
        })
        .collect();
    for _ in 0..MAX_HOPS - 1 {
        let ids: HashSet<String> = (walks.iter())
            .filter(|w| w.parent.len() < MAX_VISITED)
            .flat_map(|w| w.wave.iter().map(|(id, ..)| id.clone()))
            .collect();
        if ids.is_empty() {
            break;
        }
        g.reach(ids.iter().map(String::as_str), Outgoing)?;
        for walk in &mut walks {
            let mut next = Vec::new();
            for (id, depth, unnamed) in std::mem::take(&mut walk.wave) {
                if walk.parent.len() >= MAX_VISITED {
                    break;
                }
                walk.visit(&id, depth, named);
                for (n, e) in g.near(&id, Outgoing)? {
                    if walk.parent.len() >= MAX_VISITED {
                        break;
                    }
                    if e.kind != "calls" || walk.parent.contains_key(&n.id) {
                        continue;
                    }
                    let unnamed = if named.contains(&n.id) {
                        0
                    } else {
                        unnamed + 1
                    };
                    if unnamed <= MAX_BRIDGE {
                        next.push((n.id.clone(), depth + 1, unnamed));
                        (walk.parent).insert(n.id.clone(), (Some(id.clone()), (n, Some(e))));
                    }
                }
            }
            walk.wave = next;
        }
    }
    let mut best: Vec<Step> = Vec::new();
    for mut walk in walks {
        for (id, depth, _) in std::mem::take(&mut walk.wave) {
            walk.visit(&id, depth, named);
        }
        let mut chain = Vec::new();
        let mut at = walk.end;
        while let Some((from, step)) = at.and_then(|id| walk.parent.remove(&id)) {
            chain.push(step);
            at = from;
        }
        if chain.len() > best.len() {
            chain.reverse();
            best = chain;
        }
    }
    Ok(best)
}

/// Synthesized edges at the named symbols, except those on the shown path.
fn links(g: &Graph, named: &Named, shown: &HashSet<String>) -> Outcome<Vec<String>> {
    let nodes: Vec<&Node> = named.nodes.iter().chain(named.data.iter()).collect();
    for direction in [Incoming, Outgoing] {
        g.reach(nodes.iter().map(|n| n.id.as_str()), direction)?;
    }
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    for n in nodes {
        for (other, e) in both(g, &n.id)? {
            if lines.len() >= 6 {
                return Ok(lines);
            }
            if !synthesized(&e)
                || other.id == n.id
                || (shown.contains(&e.source) && shown.contains(&e.target))
            {
                continue;
            }
            let (from, to) = if e.source == n.id {
                (n, &other)
            } else {
                (&other, n)
            };
            if seen.insert(format!("{}>{}", from.name, to.name)) {
                let how = dynamic(&e).unwrap_or_else(|| e.kind.clone());
                lines.push(format!("- {} → {}   [{how}]", from.name, to.name));
            }
        }
    }
    Ok(lines)
}

fn links_text(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "**Dynamic-dispatch links among your symbols**\n(synthesized — the indirect hops grep/Read would reconstruct; the `@file:line` is the wiring site)\n\n{}\n\n",
        lines.join("\n")
    )
}

fn section(text: String) -> String {
    if text.is_empty() {
        text
    } else {
        text + "\n"
    }
}

pub fn build(g: &Graph, query: &str, topic: Option<&Topic>) -> Outcome<Flow> {
    let tokens = tokens(query);
    if tokens.len() < 2 {
        return Ok(Flow::default());
    }
    let named = resolve(g, tokens, topic)?;
    let ids = || (named.nodes.iter().chain(named.data.iter())).map(|n| n.id.clone());
    if named.nodes.len() < 2 {
        let lines = links(g, &named, &HashSet::new())?;
        let list: Vec<Node> = named.nodes.iter().cloned().collect();
        let dispatch = boundaries::dispatch(g, &list, &named.nodes)?;
        if lines.is_empty() && dispatch.is_empty() {
            return Ok(Flow::default());
        }
        let text =
            links_text(&lines) + &section(dispatch) + "> Full source for these symbols is below.\n";
        return Ok(Flow {
            text,
            named: ids().collect(),
            unique: named.unique,
            ..Flow::default()
        });
    }

    let best = longest(g, &named.nodes)?;
    let path: HashSet<String> = best.iter().map(|(n, _)| n.id.clone()).collect();
    let calls = (best.windows(2))
        .filter_map(|w| Some((w[0].0.id.clone(), w[1].1.as_ref()?.line.filter(|l| *l > 0)?)))
        .collect();
    let whole = best.len() >= 3;
    let covered = |t: &Token| t.kept.iter().any(|id| path.contains(id));

    // A short path is not shown, but it still connects its two ends.
    let mut open: Vec<Node> = if whole {
        (named.tokens.iter())
            .filter(|t| !covered(t))
            .flat_map(|t| &t.kept)
            .filter_map(|id| named.nodes.get(id).cloned())
            .collect()
    } else {
        (named.nodes.iter())
            .filter(|n| !path.contains(&n.id))
            .cloned()
            .collect()
    };
    let mut dispatch = String::new();
    if !open.is_empty() {
        open.sort_by_key(|n| !named.unique.contains(&n.id));
        if whole {
            open.insert(0, best[best.len() - 1].0.clone());
        }
        dispatch = boundaries::dispatch(g, &open, &named.nodes)?;
    }
    let families: Vec<(&str, &[Node])> = (named.tokens.iter())
        .filter(|t| t.family.len() >= MIN_FAMILY && !covered(t))
        .map(|t| (t.text.as_str(), t.family.as_slice()))
        .collect();
    let interfaces = if families.is_empty() {
        String::new()
    } else {
        boundaries::interfaces(g, &families, &named.nodes)?
    };
    let none = HashSet::new();
    let lines = links(g, &named, if whole { &path } else { &none })?;
    if !whole && lines.is_empty() && dispatch.is_empty() && interfaces.is_empty() {
        return Ok(Flow::default());
    }
    let mut text = String::new();
    if whole {
        text += "**Flow (call path among the symbols you queried)**\n\n";
        for (i, (n, e)) in best.iter().enumerate() {
            if let Some(e) = e {
                let how = dynamic(e).unwrap_or_else(|| e.kind.clone());
                text += &format!("   ↓ {how}\n");
            }
            text += &format!("{}. {} ({}:{})\n", i + 1, n.name, n.file, n.line);
        }
        text.push('\n');
    }
    text += &links_text(&lines);
    text += &section(dispatch);
    text += &section(interfaces);
    text += "> Full source for these symbols is below — the call flow among them, followed by their bodies.\n";
    Ok(Flow {
        text,
        path,
        named: ids().collect(),
        unique: named.unique,
        calls,
    })
}
