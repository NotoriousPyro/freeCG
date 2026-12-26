// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `explore`: the source that answers a question, in one call. Ported from
//! handleExplore of SpannerCG's src/mcp/tools.ts, but no longer equal to it. A query that
//! lists symbols gets the bodies of those symbols first, see `named`. For any
//! other query the words that a file shares with it lead, see
//! `Catalog::topic`. baseline/explore-eval measures the files that questions
//! find, baseline/agent-bench what an agent still opens afterwards.
mod blast;
mod boundaries;
mod budget;
mod context;
mod dispatch;
mod excerpt;
mod flow;
mod graph;
mod named;
mod paths;
mod rank;
mod sections;
mod seeds;
#[cfg(test)]
mod shared;
mod text;

use super::tools::{plural, prefix, string, units, Outcome};
use budget::Budget;
use freecg_contracts::Direction::{Incoming, Outgoing};
use freecg_overlay::catalog::{Catalog, History, Topic};
use graph::{Graph, Read, Subgraph};
use rank::Ranked;
use sections::Files;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::{atomic::AtomicBool, Arc},
};

/// A shorter part of a file says too little.
const LEAST: usize = 700;
/// Files that an answer to a question names without their source.
const NEXT: usize = 20;
/// Such a file needs this share of the best score.
const NEXT_MIN: f64 = 0.15;
const NOT_SHOWN: &str = "**Not shown above — explore these names for their source**";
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
    let mut out = vec![NOT_SHOWN.into(), String::new()];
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

/// Where to look next for a question: the files whose words fit it best after
/// those shown, as far as they fit into `room`.
fn next_best(
    g: &Graph,
    topic: &Topic,
    shown: &HashSet<&str>,
    mut room: usize,
) -> Outcome<Vec<String>> {
    let mut out = vec![NOT_SHOWN.to_owned(), String::new()];
    room = room.saturating_sub(units(NOT_SHOWN) + 2);
    let files = (topic.files.iter().filter(|f| f.1 >= NEXT_MIN)).map(|(file, _)| file.as_str());
    for file in files
        .filter(|f| !shown.contains(f) && !g.last(f))
        .take(NEXT)
    {
        g.check()?;
        let names = rank::best_in(g, file, topic)?;
        let names: Vec<_> = (names.iter().filter(|n| n.kind != "file"))
            .map(|n| format!("{}:{}", n.name, n.line))
            .collect();
        let line = match names.is_empty() {
            true => format!("- {file}"),
            false => format!("- {file}: {}", names.join(", ")),
        };
        let Some(left) = room.checked_sub(units(&line) + 1) else {
            break;
        };
        room = left;
        out.push(line);
    }
    if out.len() == 2 {
        out.clear();
    }
    Ok(out)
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

pub use paths::without;
pub use text::few_words;

/// How an answer says that a name is not in the index.
pub const NO_DEFINITION: &str = "No definition in the index: ";

fn lost_note(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        "**{NO_DEFINITION}{}.** A dependency may define them, which is not indexed. The code below only uses or resembles them.\n\n",
        names.join(", ")
    )
}

/// Names in a query that only symbols are spelled like.
pub fn named_in(query: &str) -> impl Iterator<Item = &str> {
    let words = query.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'));
    words.filter(|w| text::spelled(w)).take(8)
}

/// Reads the earlier commits. Only a question needs them.
pub type Past<'a> = &'a dyn Fn() -> Option<Arc<History>>;

pub fn run(
    catalog: &Catalog,
    read: Read,
    past: Past,
    args: &Value,
    room: usize,
    cancel: &AtomicBool,
) -> Outcome<String> {
    let query = text::normalize(string(args, "query")?);
    let g = &Graph::new(catalog, read, &query, cancel);
    let files = catalog.files().iter().map(|f| f.path.as_str());
    // The parts of a path are neither words nor symbols of the question.
    let (paths, symbols) = paths::take(files, &query);
    let indexed = catalog.files().len();
    let budget = &Budget::new(indexed, room);
    let asked = args["maxFiles"].as_f64().filter(|n| *n != 0.0);
    let asked = asked.map(|n| n.clamp(1.0, 20.0).ceil() as usize);
    // Next to a file a few names are enough, unless they drown in other words.
    let exact = !paths.is_empty() && text::mostly_symbols(&symbols);
    let names = text::lists_symbols(&symbols) || text::only_qualified(&symbols);
    if exact || names || text::single(&symbols) {
        let flow = flow::build(g, &symbols, None)?;
        g.phase("flow");
        if let Some(text) = named::answer(g, &symbols, &paths, &flow, budget, asked)? {
            g.phase("text");
            if std::env::var_os("FREECG_PROFILE").is_some() {
                eprintln!("{}", g.profile());
            }
            return Ok(text);
        }
    }
    let topic = match text::lists_symbols(&symbols) {
        true => None,
        false => Some(g.catalog.topic(&query, past().as_deref(), cancel)?),
    };
    let topic = topic.as_ref().filter(|t| !t.files.is_empty());
    g.phase("topic");
    let mut graph = context::relevant(g, &query, topic)?;
    g.phase("context");
    if graph.nodes.len() == 0 {
        return Ok(format!("No relevant code found for \"{query}\""));
    }
    // For a question, many files with less room each find more than a few long ones.
    let most = asked.unwrap_or(budget.files * if topic.is_some() { 2 } else { 1 });

    let glue = &glue(g, &mut graph)?;
    let mut seeds = seeds::seed(g, &symbols, topic, &mut graph)?;
    let chosen = paths::lead(g, &symbols, &paths, &mut graph, &mut seeds)?;
    let mut ranked = rank::rank(g, &query, topic, &mut graph, &seeds, &chosen)?;
    // A named file is there for what the question asks of it.
    for group in &mut ranked.groups {
        if group.nodes.iter().any(|n| chosen.contains(&n.id)) {
            group.nodes.retain(|n| chosen.contains(&n.id));
        }
    }
    let ranked = &ranked;
    let lost = match names {
        true => named::lost(g, &symbols)?,
        false => vec![],
    };
    g.phase("rank");
    let graph = &graph;
    let flow = &flow::build(g, &symbols, topic)?;
    g.phase("flow");
    let mut loose = HashMap::new();
    for path in &paths {
        let own = g.catalog.in_file(&path.file)?;
        let blocks = named::loose(&symbols, &own, &*g.source(&path.file)?);
        loose.insert(path.file.clone(), blocks);
    }
    let files = Files {
        loose: &loose,
        g,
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
    lines.extend([
        "**Source Code**".into(),
        String::new(),
        VERBATIM.into(),
        String::new(),
    ]);

    let mut size = units(&lines.join("\n"));
    let mut shown: Vec<usize> = Vec::new();
    let (mut partial, mut trimmed) = (0, false);
    let mut missed: Vec<String> = Vec::new();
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
        let source = &g.source(&group.file)?;
        let left = budget.total.saturating_sub(size + 200);
        // The best file may take more, since the answer is most likely there. The
        // others take less, so that more of them fit.
        let (whole_most, limit) = match topic {
            None => (budget.per_file * 3, budget.per_file),
            Some(_) if shown.is_empty() => (budget.per_file / 2, budget.per_file * 5 / 4),
            Some(_) if shown.len() < 3 => (budget.per_file / 5, (budget.per_file / 5).max(LEAST)),
            Some(_) => (budget.per_file / 5, (budget.per_file / 10).max(LEAST)),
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
        missed.extend(section.missed);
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

    if topic.is_none() && budget.extras {
        lines.extend(others(ranked, shown.len()));
    }
    let mut end = Vec::new();
    if !missed.is_empty() {
        missed.truncate(8);
        end.extend([
            String::new(),
            format!("Relevant but trimmed for size: {}.", missed.join(", ")),
        ]);
    }
    if trimmed || partial > 0 {
        end.extend([String::new(), named::MORE.into()]);
    }
    let most = budget.most;
    if let Some(topic) = topic {
        let files = shown.iter().map(|i| ranked.groups[*i].file.as_str());
        let texts = [&flow.text, &lines.join("\n"), &end.join("\n")];
        let used: usize = texts.iter().map(|t| units(t) + 1).sum();
        let room = most.saturating_sub(used);
        lines.extend(next_best(g, topic, &files.collect(), room)?);
    }
    lines.extend(end);

    let output = cut(lost_note(&lost) + &flow.text + &lines.join("\n"), most);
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
