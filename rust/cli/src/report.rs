// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! One self-contained HTML page about a checkout. It loads nothing from the
//! network and runs no script.
use crate::workspace::Workspace;
use freecg_contracts::{Direction, Error, Id};
use freecg_overlay::catalog::Catalog;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    fs,
    path::Path,
    sync::atomic::AtomicBool,
};

/// First bytes of every report. Any other existing file is left alone.
const MARK: &str = "<!DOCTYPE html>\n<!-- freecg report -->\n";
const ROWS: usize = 12;

/// How a link was found, in display order: name, light and dark colour.
const ORIGINS: [(&str, &str, &str); 7] = [
    ("compiler index", "#1b7f4b", "#3fb573"),
    ("types and members", "#2563c9", "#6aa1ff"),
    ("imports", "#0d8a9c", "#43c0d1"),
    ("names in scope", "#7a5bd0", "#a68cf0"),
    ("source structure", "#64748b", "#94a3b8"),
    ("frameworks", "#c2700c", "#f0a04b"),
    ("run-time dispatch", "#c43d6b", "#f07a9f"),
];

fn origin(provenance: Option<&str>, metadata: Option<&str>) -> usize {
    if provenance.is_some_and(|p| p.starts_with("scip")) {
        return 0;
    }
    let Some(data) = metadata.and_then(|m| serde_json::from_str::<Value>(m).ok()) else {
        return 4;
    };
    if data.get("synthesizedBy").is_some() {
        return 6;
    }
    match data["resolvedBy"].as_str() {
        Some("instance-method" | "qualified-name") => 1,
        Some("import" | "file-path") => 2,
        Some("framework") => 5,
        Some(_) => 3,
        None => 4,
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The usual spelling of a language. `app.js` has the same list.
fn spelled(language: &str) -> String {
    let known = match language {
        "javascript" => "JavaScript",
        "typescript" => "TypeScript",
        "jsx" => "JSX",
        "tsx" => "TSX",
        "cpp" => "C++",
        "csharp" => "C#",
        "objc" => "Objective-C",
        "php" => "PHP",
        "xml" => "XML",
        "yaml" => "YAML",
        "json" => "JSON",
        "vbnet" => "VB.NET",
        "cobol" => "COBOL",
        "cfml" => "CFML",
        "arkts" => "ArkTS",
        _ => {
            let mut rest = language.chars();
            return rest
                .next()
                .map_or_else(String::new, |c| c.to_uppercase().chain(rest).collect());
        }
    };
    known.to_owned()
}

fn percent(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

/// Largest first, then by name.
fn ranked<K: Ord + Clone>(counts: impl IntoIterator<Item = (K, usize)>) -> Vec<(K, usize)> {
    let mut rows: Vec<_> = counts.into_iter().filter(|(_, n)| *n > 0).collect();
    rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    rows
}

/// A titled list. Each row has a label in HTML, a count and a bar.
fn table(title: &str, unit: &str, rows: &[(String, usize)]) -> String {
    let most = rows.iter().map(|r| r.1).max().unwrap_or(1);
    let mut out = format!("<section><h2>{title}<span>{unit}</span></h2>");
    if rows.is_empty() {
        out.push_str("<p class=none>None</p>");
    }
    for (label, count) in rows {
        let _ = write!(
            out,
            "<div class=row><div class=label>{label}</div><b>{}</b><i style=\"width:{:.1}%\"></i></div>",
            grouped(*count),
            percent(*count, most)
        );
    }
    out + "</section>"
}

/// The totals and lists of one view, without a page around them.
pub fn body(catalog: &Catalog, cancel: &AtomicBool) -> Result<String, Error> {
    let snapshot = catalog.snapshot();
    let (reader, ids) = (snapshot.reader(), &snapshot.ids(cancel)?);
    let totals = catalog.totals()?;

    let mut names: Vec<String> = Vec::new();
    let mut place: HashMap<String, usize> = HashMap::new();
    let mut file_of: HashMap<&Id, usize> = HashMap::with_capacity(ids.len());
    for batch in ids.chunks(512) {
        for (id, node) in batch.iter().zip(reader.nodes(batch, cancel)?) {
            let Some(node) = node else { continue };
            let next = names.len();
            let at = *place.entry(node.file.clone()).or_insert(next);
            if at == next {
                names.push(node.file);
            }
            file_of.insert(id, at);
        }
    }
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    let mut origins = [0; ORIGINS.len()];
    let mut callers: HashMap<Id, usize> = HashMap::new();
    let mut across = vec![0; names.len()];
    for batch in ids.chunks(512) {
        for edges in reader.edges(batch, Direction::Outgoing, cancel)? {
            let mut called = HashSet::new();
            for e in edges {
                *kinds.entry(e.kind.clone()).or_default() += 1;
                // Every symbol is contained in something. That says nothing about links.
                if e.kind == "contains" {
                    continue;
                }
                origins[origin(e.provenance.as_deref(), e.metadata.as_deref())] += 1;
                let ends = (file_of.get(&e.source), file_of.get(&e.target));
                if let (Some(a), Some(b)) = ends {
                    if a != b {
                        across[*a] += 1;
                        across[*b] += 1;
                    }
                }
                if e.kind == "calls" && called.insert(e.target.clone()) {
                    *callers.entry(e.target).or_default() += 1;
                }
            }
        }
    }

    let mut top = ranked(callers);
    top.truncate(ROWS);
    let wanted: Vec<Id> = top.iter().map(|(id, _)| id.clone()).collect();
    let called: Vec<_> = reader
        .nodes(&wanted, cancel)?
        .into_iter()
        .zip(&top)
        .filter_map(|(node, (_, count))| {
            let n = node?;
            let (name, file) = (escape(&n.name), escape(&n.file));
            Some((
                format!(
                    "<code data-id=\"{}\">{name}</code><small>{file}:{}</small>",
                    escape(&n.id),
                    n.line
                ),
                *count,
            ))
        })
        .collect();
    let mut busy = ranked(names.iter().map(|f| f.as_str()).zip(across));
    busy.truncate(ROWS);
    let busy: Vec<_> = (busy.into_iter())
        .map(|(file, n)| {
            let file = escape(file);
            (format!("<code data-file=\"{file}\">{file}</code>"), n)
        })
        .collect();
    let mut languages: BTreeMap<&str, usize> = BTreeMap::new();
    for file in catalog.files() {
        *languages.entry(&file.language).or_default() += 1;
    }
    let spoken = languages.len();
    let plain = |rows: Vec<(String, usize)>| -> Vec<(String, usize)> {
        let rows = rows.into_iter().take(ROWS);
        rows.map(|(k, n)| (escape(&k.replace('_', " ")), n))
            .collect()
    };
    let languages = plain(ranked(languages.into_iter().map(|(k, n)| (spelled(k), n))));
    let edges = plain(ranked(kinds));
    let symbols = plain(ranked(totals.kinds.clone()));

    let links: usize = origins.iter().sum();
    let (mut bar, mut legend) = (String::new(), String::new());
    for (i, ((name, ..), count)) in ORIGINS.iter().zip(origins).enumerate() {
        if count > 0 {
            let share = percent(count, links);
            let _ = write!(
                bar,
                "<i class=o{i} style=\"flex-grow:{count}\" title=\"{name}\"></i>"
            );
            let _ = write!(
                legend,
                "<li><i class=o{i}></i>{name} <b>{share:.1}%</b> <small>{}</small></li>",
                grouped(count)
            );
        }
    }
    let cards: String = [
        ("files", catalog.files().len()),
        ("languages", spoken),
        ("symbols", totals.nodes),
        ("links", totals.edges),
    ]
    .iter()
    .map(|(name, n)| format!("<div><b>{}</b>{name}</div>", grouped(*n)))
    .collect();
    let mut incomplete = String::new();
    if !snapshot.degraded.is_empty() {
        let _ = write!(
            incomplete,
            "<details><summary>{} incomplete {}</summary><ul>",
            grouped(snapshot.degraded.len()),
            if snapshot.degraded.len() == 1 {
                "file"
            } else {
                "files"
            }
        );
        for (path, reason) in snapshot.degraded.iter().take(200) {
            let (path, reason) = (escape(path), escape(reason));
            let _ = write!(incomplete, "<li><code>{path}</code> {reason}</li>");
        }
        incomplete.push_str("</ul></details>");
    }
    // A graph fetched from a team server may not carry them.
    let unlinked = match catalog.unlinked().unwrap_or(0) {
        0 => String::new(),
        n => format!(
            "<p class=unlinked>{} uses of a name lead to nothing in this repository. Most belong to libraries or the language itself.</p>",
            grouped(n)
        ),
    };
    let sections = [
        table("Most called", "distinct callers", &called),
        table("Busiest files", "links to other files", &busy),
        table("Languages", "files", &languages),
        table("Symbols", "by kind", &symbols),
        table("Links", "by kind", &edges),
    ]
    .concat();
    Ok(format!(
        "<div class=cards>{cards}</div>\
<section class=wide><h2>How links were found<span>{total} links between symbols</span></h2><div class=bar>{bar}</div><ul class=legend>{legend}</ul></section>\
<div class=grid>{sections}</div>{incomplete}{unlinked}",
        total = grouped(links),
    ))
}

/// The styles that `body` needs.
pub fn style() -> String {
    let colours = |pick: fn(&(&'static str, &'static str, &'static str)) -> &'static str| {
        let rules = ORIGINS.iter().enumerate();
        rules
            .map(|(i, o)| format!(".o{i}{{background:{}}}", pick(o)))
            .collect::<String>()
    };
    format!(
        "{}{}@media(prefers-color-scheme:dark){{{}}}",
        include_str!("report.css"),
        colours(|o| o.1),
        colours(|o| o.2)
    )
}

fn render(work: &Workspace, cancel: &AtomicBool) -> Result<String, Error> {
    let title = work.root.file_name().unwrap_or(work.root.as_os_str());
    let title = escape(&title.to_string_lossy());
    let head = escape(&work.head[..work.head.len().min(10)]);
    let edits = match work.catalog.snapshot().changed.len() {
        0 => "no uncommitted changes".to_owned(),
        1 => "1 changed file included".to_owned(),
        n => format!("{} changed files included", grouped(n)),
    };
    Ok(format!(
        "{MARK}<html lang=en><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\">\
<title>{title} · freeCG</title><style>{style}</style></head><body>\
<header>{logo}<strong>free<em>CG</em></strong></header><main><h1>{title}</h1><p class=about>commit <code>{head}</code> · {edits}</p>{body}\
<footer>Written by freecg {version}. Contains names and paths from your source.</footer></main></body></html>\n",
        style = style(),
        body = body(&work.catalog, cancel)?,
        logo = include_str!("../../../plugin/assets/logo.svg"),
        version = env!("CARGO_PKG_VERSION"),
    ))
}

pub fn write(work: &Workspace, path: &Path, cancel: &AtomicBool) -> Result<(), String> {
    match fs::read(path) {
        Ok(old) if !old.starts_with(MARK.as_bytes()) => {
            return Err("report: the file exists and is not a freecg report".into())
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("report: {e}")),
        _ => {}
    }
    let page = render(work, cancel).map_err(|e| format!("report: {e:?}"))?;
    fs::write(path, page).map_err(|e| format!("report: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_and_escapes() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_234_567), "1,234,567");
        assert_eq!(
            escape("<a href='x'>&\""),
            "&lt;a href=&#39;x&#39;&gt;&amp;&quot;"
        );
        assert_eq!(
            ranked([("b", 2), ("a", 2), ("c", 3), ("d", 0)]),
            [("c", 3), ("a", 2), ("b", 2)]
        );
    }

    #[test]
    fn groups_links_by_origin() {
        let by = |provenance, metadata| ORIGINS[origin(provenance, metadata)].0;
        assert_eq!(by(Some("scip"), None), "compiler index");
        assert_eq!(by(None, Some(r#"{"resolvedBy":"import"}"#)), "imports");
        assert_eq!(
            by(None, Some(r#"{"resolvedBy":"instance-method"}"#)),
            "types and members"
        );
        assert_eq!(
            by(None, Some(r#"{"resolvedBy":"exact-match"}"#)),
            "names in scope"
        );
        assert_eq!(
            by(Some("heuristic"), Some(r#"{"synthesizedBy":"x"}"#)),
            "run-time dispatch"
        );
        assert_eq!(by(None, None), "source structure");
    }
}
