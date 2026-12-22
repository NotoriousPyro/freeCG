// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Where the static path ends: calls through a key, and methods with many
//! implementations. Naming the place is better than guessing an edge.
use super::{
    super::tools::{units, Outcome},
    dispatch::scan,
    graph::{inherits, Graph, Node, Nodes},
    text::regex,
};
use freecg_contracts::Direction::{Incoming, Outgoing};
use std::collections::{HashMap, HashSet};

const NAMED: &str = " ← you named this";

pub fn dispatch(g: &Graph, scan_list: &[Node], named: &Nodes) -> Outcome<String> {
    let mut notes = Vec::new();
    let mut nodes = HashSet::new();
    let mut sites = HashSet::new();
    let (mut scanned, mut size) = (0, 0);
    for n in scan_list {
        if notes.len() >= 4 || scanned >= 8 || size > 200_000 {
            break;
        }
        if !nodes.insert(&n.id) || n.line == 0 || n.detail.end_line == 0 {
            continue;
        }
        let source = g.source(&n.file)?;
        let body = source.cut(n.line, n.detail.end_line);
        scanned += 1;
        size += units(body);
        for site in scan(body, &n.detail.language, n.line) {
            if notes.len() >= 4 {
                break;
            }
            if !sites.insert((n.file.clone(), site.line, site.form)) {
                continue;
            }
            let more = match site.more {
                0 => String::new(),
                1 => " (+1 more such site in this body)".into(),
                n => format!(" (+{n} more such sites in this body)"),
            };
            notes.push(format!(
                "- `{}` ({}:{}) — {}: `{}`{more}",
                n.name, n.file, site.line, site.label, site.snippet
            ));
            if let Some(key) = site.key {
                notes.extend(candidates(g, &key, site.typed, named, &n.id)?);
            }
        }
    }
    if notes.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "**Dynamic boundaries (the static path ends at runtime dispatch)**\n\n{}\n\n> These sites choose their call target at runtime (registry / bus / reflection) — the site shown IS where the flow continues. To follow it, run freecg_explore or freecg_node on a candidate; source for the sites above is included below.\n",
        notes.join("\n")
    ))
}

/// Likely targets for a dispatch key: names that follow a convention, then
/// search hits that contain the key.
fn candidates(
    g: &Graph,
    key: &str,
    typed: bool,
    named: &Nodes,
    own: &str,
) -> Outcome<Option<String>> {
    let normal = |s: &str| -> String {
        (s.to_lowercase().chars())
            .filter(char::is_ascii_alphanumeric)
            .collect()
    };
    let wanted = normal(key);
    if wanted.len() < 3 {
        return Ok(None);
    }
    let mut found = Nodes::default();
    let mut consider = |n: &Node| {
        let name = normal(&n.name);
        if n.id != own
            && (super::graph::callable(&n.kind) || n.kind == "class")
            && name.len() >= 3
            && (name.contains(&wanted) || wanted.contains(&name))
        {
            found.insert(n);
        }
    };
    let title = key[..1].to_ascii_uppercase() + &key[1..];
    let probes = if typed {
        vec![format!("{key}Handler"), key.into()]
    } else {
        vec![
            key.into(),
            format!("on{title}"),
            format!("handle{title}"),
            format!("{key}Handler"),
            format!("handle_{key}"),
        ]
    };
    for probe in probes {
        g.named(&probe)?.iter().for_each(&mut consider);
    }
    let hits = g.search(key, 12, &[])?;
    hits.iter().for_each(|(n, _)| consider(n));
    if found.len() == 0 {
        return Ok((hits.len() >= 12 && key.len() < 5).then(|| {
            format!(
                "  key `{key}` is too generic to shortlist ({}+ matches)",
                hits.len()
            )
        }));
    }
    // A constructor repeats its class.
    let classes: HashSet<(&str, &str)> = (found.iter())
        .filter(|n| n.kind == "class")
        .map(|n| (n.name.as_str(), n.file.as_str()))
        .collect();
    let names: HashSet<&str> = named.iter().map(|n| n.name.as_str()).collect();
    let known = |n: &Node| named.contains(&n.id) || names.contains(n.name.as_str());
    let mut list: Vec<&Node> = (found.iter())
        .filter(|n| n.kind == "class" || !classes.contains(&(n.name.as_str(), n.file.as_str())))
        .collect();
    list.sort_by_key(|n| !known(n));
    let mut shown = Vec::new();
    for n in list.into_iter().take(4) {
        let mut display = match n.detail.qualified_name.as_str() {
            "" => n.name.clone(),
            name => name.into(),
        };
        let mut target = n.clone();
        if typed && n.kind == "class" {
            let entry = regex!(
                r"^(?i-u:handle|handleAsync|execute|executeAsync|consume|consumeAsync|run|__invoke)$"
            );
            let edges = g.edges(&n.id, Outgoing)?;
            let members = edges.iter().filter(|e| e.kind == "contains");
            g.fetch(members.clone().map(|e| e.target.as_str()))?;
            for e in members {
                let method = g.node(&e.target)?;
                if let Some(m) = method.filter(|m| m.kind == "method" && entry.is_match(&m.name)) {
                    display = format!("{}.{}", n.name, m.name);
                    target = m;
                    break;
                }
            }
        }
        let mark = if known(n) { NAMED } else { "" };
        shown.push(format!(
            "`{display}` ({}:{}){mark}",
            target.file, target.line
        ));
    }
    Ok(Some(format!(
        "  candidates for key `{key}`: {}",
        shown.join(", ")
    )))
}

fn container(g: &Graph, id: &str) -> Outcome<Option<Node>> {
    let edges = g.edges(id, Incoming)?;
    match edges.iter().find(|e| e.kind == "contains") {
        Some(e) => g.node(&e.source),
        None => Ok(None),
    }
}

/// Report a named method whose definitions mostly implement one type. Types
/// are compared by all their implementations, since the definitions at hand
/// are only a search sample.
pub fn interfaces(g: &Graph, tokens: &[(&str, &[Node])], named: &Nodes) -> Outcome<String> {
    const SAMPLE: usize = 40;
    const LEAST: usize = 8;
    let classy = |n: &Node| {
        matches!(
            n.kind.as_str(),
            "class" | "struct" | "interface" | "trait" | "protocol" | "abstract"
        )
    };
    let members = || (tokens.iter()).flat_map(|(_, family)| family.iter().take(SAMPLE));
    g.warm(members().map(|m| m.id.as_str()), Incoming)?;
    let mut owners = Vec::new();
    for m in members() {
        let edges = g.edges(&m.id, Incoming)?;
        owners.extend(
            edges
                .iter()
                .find(|e| e.kind == "contains")
                .map(|e| e.source.clone()),
        );
    }
    g.fetch(owners.iter().map(String::as_str))?;
    g.warm(owners.iter().map(String::as_str), Outgoing)?;
    let mut parents = Vec::new();
    for id in &owners {
        let edges = g.edges(id, Outgoing)?;
        parents.extend(
            edges
                .iter()
                .filter(|e| inherits(e))
                .map(|e| e.target.clone()),
        );
    }
    g.fetch(parents.iter().map(String::as_str))?;
    g.warm(parents.iter().map(String::as_str), Incoming)?;

    let names: HashSet<&str> = named.iter().map(|n| n.name.as_str()).collect();
    let mut notes = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (token, family) in tokens {
        if notes.len() >= 3 {
            break;
        }
        let mut supers: Vec<(Node, usize, Vec<&Node>)> = Vec::new();
        let mut at: HashMap<String, usize> = HashMap::new();
        for m in family.iter().take(SAMPLE) {
            let Some(owner) = container(g, &m.id)?.filter(classy) else {
                continue;
            };
            for e in g.edges(&owner.id, Outgoing)?.iter().filter(|e| inherits(e)) {
                let parent = g.node(&e.target)?;
                let Some(parent) = parent.filter(|p| classy(p) && units(&p.name) >= 3) else {
                    continue;
                };
                let i = *at.entry(parent.id.clone()).or_insert_with(|| {
                    supers.push((parent, 0, Vec::new()));
                    supers.len() - 1
                });
                supers[i].1 += 1;
                if supers[i].2.len() < 6 {
                    supers[i].2.push(m);
                }
            }
        }
        let mut best: Option<(usize, usize)> = None;
        for (i, (parent, count, _)) in supers.iter().enumerate() {
            if *count < 2 {
                continue;
            }
            let all = g.edges(&parent.id, Incoming)?;
            let all = all.iter().filter(|e| inherits(e)).count();
            if all >= LEAST && best.is_none_or(|(most, _)| all > most) {
                best = Some((all, i));
            }
        }
        let Some((all, i)) = best else { continue };
        let (parent, _, targets) = &supers[i];
        if !seen.insert(parent.id.clone()) {
            continue;
        }
        let mut examples = Vec::new();
        for m in targets.iter().take(4) {
            let owner = container(g, &m.id)?;
            let owner = owner.map_or(String::new(), |o| o.name.clone());
            let mark = if names.contains(owner.as_str()) {
                NAMED
            } else {
                ""
            };
            examples.push(format!(
                "`{owner}.{}` ({}:{}){mark}",
                m.name, m.file, m.line
            ));
        }
        let more = match all.saturating_sub(examples.len()) {
            0 => String::new(),
            n => format!(" +{n} more"),
        };
        notes.push(format!(
            "- `{token}` → runtime dispatch to **{all}** types implementing `{}` — the static path ends here, the target is chosen at runtime. e.g. {}{more}",
            parent.name,
            examples.join(", ")
        ));
    }
    if notes.is_empty() {
        return Ok(String::new());
    }
    Ok(format!(
        "**Interface dispatch (a named method has many implementations)**\n\n{}\n\n> The method above is dispatched at runtime to one of the listed implementations (a registry / plugin / strategy interface) — there is no single static caller→callee edge; the implementations ARE the continuations. To follow one, run freecg_explore on a listed target.\n",
        notes.join("\n")
    ))
}
