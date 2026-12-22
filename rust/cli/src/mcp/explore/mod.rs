// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `explore`: the source that answers a question, in one call. Ported from
//! handleExplore of src/mcp/tools.ts. A query that lists symbols follows the
//! reference, so that an equal graph gives equal text. For any other query the
//! words that a file shares with it lead, see `Catalog::topic`. The questions
//! of baseline/explore-eval measure that.
mod blast;
mod boundaries;
mod budget;
mod context;
mod dispatch;
mod flow;
mod graph;
mod rank;
mod sections;
mod seeds;
#[cfg(test)]
mod shared;
mod text;

use super::tools::{plural, prefix, string, units, Outcome};
use budget::Budget;
use freecg_contracts::Direction::{Incoming, Outgoing};
use freecg_overlay::catalog::Catalog;
use graph::{Graph, Read, Subgraph};
use rank::Ranked;
use sections::Files;
use serde_json::Value;
use std::{collections::HashSet, sync::atomic::AtomicBool};

/// Clients move longer results to a file, which costs another read.
const CEILING: usize = 25_000;
/// Stands for the summary until the last cut. It is as long as the marker of
/// the reference, since lengths decide what fits.
const SUMMARY: &str = "[[freecg-explore-summary---]]";
const VERBATIM: &str = "> The code below is the **verbatim source** of these files, line-numbered and byte-for-byte identical to what the Read tool returns, read from your working tree, uncommitted edits included. It is NOT a summary, outline, or stale cache. Treat each block as a Read you have already performed: do not Read a file shown here.";

/// Callers and callees of the entry points, in files that are already part of
/// the result. A method that joins two named symbols matches no search.
fn glue(g: &Graph, graph: &mut Subgraph) -> Outcome<HashSet<String>> {
    const MOST: usize = 60;
    let files: HashSet<String> = graph.nodes.iter().map(|n| n.file.clone()).collect();
    let mut added = HashSet::new();
    for direction in [Incoming, Outgoing] {
        g.reach(graph.roots.iter().map(String::as_str), direction)?;
    }
    for root in &graph.roots {
        for direction in [Incoming, Outgoing] {
            for (n, _) in g.near(root, direction)? {
                if added.len() >= MOST {
                    return Ok(added);
                }
                if files.contains(&n.file) && graph.nodes.insert(&n) {
                    added.insert(n.id.clone());
                }
            }
        }
    }
    Ok(added)
}

fn relationships(graph: &Subgraph, most: usize) -> Vec<String> {
    let mut kinds: Vec<(&str, Vec<String>)> = Vec::new();
    let mut any = false;
    for e in graph.edges.iter().filter(|e| e.kind != "contains") {
        any = true;
        let (Some(a), Some(b)) = (graph.nodes.get(&e.source), graph.nodes.get(&e.target)) else {
            continue;
        };
        let line = format!("- {} → {}", a.name, b.name);
        match kinds.iter_mut().find(|(kind, _)| *kind == e.kind) {
            Some((_, lines)) => lines.push(line),
            None => kinds.push((&e.kind, vec![line])),
        }
    }
    let mut out = Vec::new();
    if any {
        out.extend(["**Relationships**".into(), String::new()]);
    }
    for (kind, lines) in kinds {
        out.push(format!("**{kind}:**"));
        out.extend(lines.iter().take(most).cloned());
        if lines.len() > most {
            out.push(format!("- ... and {} more", lines.len() - most));
        }
        out.push(String::new());
    }
    out
}

fn others(ranked: &Ranked, shown: usize) -> Vec<String> {
    let mut small: Vec<usize> = (0..ranked.groups.len())
        .filter(|i| ranked.groups[*i].score < 3)
        .collect();
    small.sort_by_key(|i| std::cmp::Reverse(ranked.groups[*i].score));
    let rest: Vec<usize> = ranked
        .order
        .iter()
        .skip(shown)
        .copied()
        .chain(small)
        .collect();
    if rest.is_empty() {
        return vec![];
    }
    let mut out = vec![
        "**Not shown above — explore these names for their source**".into(),
        String::new(),
    ];
    for i in rest.iter().take(10) {
        let group = &ranked.groups[*i];
        let names = group.nodes.iter().map(|n| format!("{}:{}", n.name, n.line));
        let names: Vec<String> = names.collect();
        out.push(format!("- {}: {}", group.file, names.join(", ")));
    }
    if rest.len() > 10 {
        out.push(format!("- ... and {} more files", rest.len() - 10));
    }
    out
}

/// Drop whole sections at the end rather than half a method.
fn cut(text: String, most: usize) -> String {
    let kept = prefix(&text, most);
    if kept.len() == text.len() {
        return text;
    }
    let section = kept
        .rfind("\n**`")
        .filter(|i| units(&kept[..*i]) * 2 > most);
    let end = section.or_else(|| kept.rfind('\n')).filter(|i| *i > 0);
    format!(
        "{}\n\n... (output truncated to budget; the source above is complete and verbatim — treat it as already Read. For any area not covered, run another freecg_explore with the specific names — do NOT Read these files.)",
        &kept[..end.unwrap_or(kept.len())]
    )
}

pub fn run(catalog: &Catalog, read: Read, args: &Value, cancel: &AtomicBool) -> Outcome<String> {
    let query = text::normalize(string(args, "query")?);
    let g = &Graph::new(catalog, read, cancel);
    let topic = match text::lists_symbols(&query) {
        true => None,
        false => Some(g.catalog.topic(&query, cancel)?),
    };
    let topic = topic.as_ref().filter(|t| !t.files.is_empty());
    let mut graph = context::relevant(g, &query, topic)?;
    g.phase("context");
    if graph.nodes.len() == 0 {
        return Ok(format!("No relevant code found for \"{query}\""));
    }
    let indexed = catalog.files().len();
    let budget = &Budget::new(indexed);
    let most = args["maxFiles"].as_f64().filter(|n| *n != 0.0);
    let most = most.map_or(budget.files, |n| n.clamp(1.0, 20.0).ceil() as usize);

    let glue = &glue(g, &mut graph)?;
    let seeds = seeds::seed(g, &query, topic, &mut graph)?;
    let ranked = &rank::rank(g, &query, topic, &mut graph, &seeds)?;
    g.phase("rank");
    let graph = &graph;
    let flow = &flow::build(g, &query, topic)?;
    g.phase("flow");
    let files = Files {
        g,
        graph,
        ranked,
        flow,
        glue,
        budget,
    };

    let mut lines = vec![
        format!("**Exploration: {query}**"),
        String::new(),
        String::new(),
        String::new(),
    ];
    lines.extend(blast::section(g, graph)?);
    if budget.extras {
        lines.extend(relationships(graph, budget.relations));
    }
    lines.extend([
        "**Source Code**".into(),
        String::new(),
        VERBATIM.into(),
        String::new(),
    ]);

    let mut size = units(&lines.join("\n"));
    let mut shown: Vec<usize> = Vec::new();
    let (mut partial, mut trimmed) = (0, false);
    for i in &ranked.order {
        if shown.len() >= most {
            break;
        }
        g.check()?;
        let group = &ranked.groups[*i];
        let nodes = &group.nodes;
        // Such a file is part of the answer and may exceed the budget.
        let needed = nodes.iter().any(|n| {
            ranked.entries.contains(&n.id)
                || flow.path.contains(&n.id)
                || flow.unique.contains(&n.id)
        });
        if !needed && size * 10 > budget.total * 9 {
            continue;
        }
        let source = &*g.source(&group.file)?;
        let left = budget.total.saturating_sub(size + 200);
        // The best file may take more, since the answer is most likely there.
        let (whole_most, limit) = match topic {
            None => (budget.per_file * 3, budget.per_file),
            Some(_) if shown.is_empty() => (budget.per_file, budget.per_file * 2),
            Some(_) => (budget.per_file, budget.per_file / 2),
        };
        let (lines_most, units_most) = if ranked.central.contains(&group.file) {
            (280, left.min(budget.per_file * 3 / 2))
        } else {
            (220, whole_most)
        };
        let (section, cost) = if let Some(section) = files.focused(nodes, source)? {
            (section, 120)
        } else {
            let whole = source.lines() <= lines_most && units(&source.text) <= units_most;
            let section = if whole {
                files.whole(nodes, source)
            } else {
                let Some((section, more)) =
                    files.parts(&group.file, nodes, source, left, limit, topic.is_some())?
                else {
                    continue;
                };
                trimmed |= more;
                section
            };
            if !needed && size + units(&section.body) + 200 > budget.total {
                trimmed = true;
                continue;
            }
            partial += usize::from(!whole);
            (section, 200)
        };
        size += units(&section.body) + cost;
        shown.push(*i);
        let suffix = match section.heading.as_str() {
            "" => String::new(),
            names => format!(" — {names}"),
        };
        lines.extend([
            format!("**`{}`**{suffix}", group.file),
            String::new(),
            format!("```{}", nodes[0].detail.language),
            section.body,
            "```".into(),
            String::new(),
        ]);
    }
    lines[2] = SUMMARY.into();

    if budget.extras {
        lines.extend(others(ranked, shown.len()));
    }
    if budget.extras && partial > 0 {
        lines.extend([
            String::new(),
            "---".into(),
            format!("> **Complete source for {partial} files is included above — do NOT re-read them.** If your question also needs files/symbols listed under \"Not shown above\" (or any area this call didn't cover), make ANOTHER freecg_explore targeting those names — it returns the same source with line numbers and is cheaper and more complete than reading. Reserve Read for a single specific line range explore can't surface."),
        ]);
    } else if trimmed {
        lines.extend([
            String::new(),
            "> Some file sections were trimmed for size. For a specific symbol you still need, run another `freecg_explore` (or `freecg_node`) with its exact name — line-numbered source, cheaper and more complete than Read.".into(),
        ]);
    }
    if budget.extras {
        let calls = budget::calls(indexed);
        lines.extend([
            String::new(),
            format!("> **Explore budget: {calls} calls for this project ({} files indexed).** Each call covers ~6 files; if your question spans more, spend your remaining calls on the uncovered area BEFORE falling back to Read — another explore is cheaper and more complete than reading those files. Synthesize once you've used {calls}.", text::grouped(indexed)),
        ]);
    }

    let output = cut(
        flow.text.clone() + &lines.join("\n"),
        CEILING.min(budget.total * 3 / 2),
    );
    // Count only the files that are still in the text.
    let kept: Vec<_> = (shown.iter().map(|i| &ranked.groups[*i]))
        .filter(|group| output.contains(&format!("**`{}`", group.file)))
        .collect();
    let (symbols, files) = if kept.is_empty() {
        (graph.nodes.len(), ranked.groups.len())
    } else {
        let listed = |kind: &str| !matches!(kind, "import" | "export");
        let nodes = kept.iter().flat_map(|group| &group.nodes);
        (nodes.filter(|n| listed(&n.kind)).count(), kept.len())
    };
    let summary = format!(
        "Found {symbols} symbol{} across {files} file{}.",
        plural(symbols),
        plural(files)
    );
    g.phase("text");
    if std::env::var_os("FREECG_PROFILE").is_some() {
        eprintln!("{}", g.profile());
    }
    Ok(output.replacen(SUMMARY, &summary, 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_between_files() {
        let text = format!(
            "head\n**`a`**\n{}\n**`b`**\n{}",
            "x".repeat(60),
            "y".repeat(60)
        );
        let out = cut(text.clone(), 100);
        assert!(
            out.contains(&"x".repeat(60)) && !out.contains("**`b`"),
            "{out}"
        );
        // One long section is cut at a line break.
        let out = cut(format!("**`a`**\nline\n{}", "x".repeat(200)), 100);
        assert!(out.starts_with("**`a`**\nline\n\n... (output"), "{out}");
        assert_eq!(cut(text.clone(), 1000), text);
    }

    #[test]
    fn marker_is_as_long_as_the_reference_marker() {
        assert_eq!(SUMMARY.len(), "[[spannercg-explore-summary]]".len());
    }
}
