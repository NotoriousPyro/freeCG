// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Who depends on the entry points, and which tests reach them.
use super::{
    super::tools::{plural, Outcome},
    graph::{Graph, Node, Subgraph},
};
use freecg_contracts::Direction::Incoming;
use freecg_overlay::catalog::rank::is_test_file;
use std::collections::HashSet;

fn quoted(files: &[&str], most: usize) -> String {
    let shown: Vec<String> = files.iter().take(most).map(|f| format!("`{f}`")).collect();
    let more = match files.len().saturating_sub(most) {
        0 => String::new(),
        n => format!(" +{n}"),
    };
    shown.join(", ") + &more
}

fn meaningful(kind: &str) -> bool {
    matches!(
        kind,
        "function"
            | "method"
            | "class"
            | "interface"
            | "struct"
            | "trait"
            | "protocol"
            | "enum"
            | "type_alias"
            | "component"
            | "constant"
            | "variable"
            | "property"
            | "field"
    )
}

/// Look for a test two more calls up. At most 64 lookups, since a common
/// helper has callers everywhere.
fn tests_above(g: &Graph, direct: &[Node]) -> Outcome<String> {
    let mut left = 64usize;
    // The reference counts one lookup past the end as exhausted.
    let mut exhausted = false;
    let mut seen: HashSet<String> = direct.iter().map(|n| n.id.clone()).collect();
    let mut wave = direct.to_vec();
    for _ in 2..=3 {
        if wave.is_empty() || left == 0 {
            break;
        }
        exhausted |= wave.len() > left;
        wave.truncate(left);
        left -= wave.len();
        g.reach(wave.iter().map(|n| n.id.as_str()), Incoming)?;
        let mut next = Vec::new();
        let mut found: Vec<Node> = Vec::new();
        for n in &wave {
            for (n, _) in g.near(&n.id, Incoming)? {
                if !seen.insert(n.id.clone()) {
                    continue;
                }
                if !is_test_file(&n.file) {
                    next.push(n);
                } else if !found.iter().any(|f| f.file == n.file) {
                    found.push(n);
                }
            }
        }
        if !found.is_empty() {
            let files: Vec<&str> = found.iter().map(|n| n.file.as_str()).collect();
            return Ok(format!("; tested via callers: {}", quoted(&files, 2)));
        }
        wave = next;
    }
    Ok(if left > 0 && !exhausted {
        "; no tests found within 3 caller hops"
    } else {
        "; no test calls this directly"
    }
    .into())
}

pub fn section(g: &Graph, graph: &Subgraph) -> Outcome<Option<String>> {
    let roots: Vec<&Node> = (graph.roots.iter())
        .filter_map(|id| graph.nodes.get(id))
        .filter(|n| meaningful(&n.kind))
        .take(5)
        .collect();
    let mut entries = Vec::new();
    for root in roots {
        let callers: Vec<Node> = (g.near(&root.id, Incoming)?.into_iter())
            .map(|(n, _)| n)
            .collect();
        if callers.is_empty() {
            continue;
        }
        let mut seen = HashSet::new();
        let (tests, users): (Vec<&str>, Vec<&str>) = (callers.iter())
            .map(|n| n.file.as_str())
            .filter(|f| seen.insert(*f))
            .partition(|f| is_test_file(f));
        let mut users = if users.is_empty() {
            String::new()
        } else {
            let more = if users.len() > 4 { " more" } else { "" };
            format!(" in {}{more}", quoted(&users, 4))
        };
        users += &if tests.is_empty() {
            tests_above(g, &callers)?
        } else {
            format!("; tests: {}", quoted(&tests, 4))
        };
        entries.push(format!(
            "- `{}` ({}:{}) — {} caller{}{users}",
            root.name,
            root.file,
            root.line,
            callers.len(),
            plural(callers.len())
        ));
    }
    if entries.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "**Blast radius — what depends on these (update/verify before editing)**\n\n{}\n",
        entries.join("\n")
    )))
}
