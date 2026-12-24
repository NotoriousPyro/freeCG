// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Symbol lookup, ported from the resolution helpers of SpannerCG's src/mcp/tools.ts.
use super::tools::Outcome;
use freecg_overlay::catalog::{Catalog, Filter, Symbol};
use regex::Regex;
use std::{collections::HashSet, sync::OnceLock};

/// SpannerCG's src/extraction/generated-detection.ts
pub fn generated(path: &str) -> bool {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN
        .get_or_init(|| {
            Regex::new(concat!(
                r"\.(pb|pulsar)\.go$|_grpc\.pb\.go$|_mocks?\.go$|^mock_[^/]+\.go$",
                r"|\.(generated|gen)\.[jt]sx?$|(\.pb|_pb|_grpc_pb)\.[jt]s$|\.min\.m?js$",
                r"|_pb2(_grpc)?\.py$|_pb2\.pyi$|\.pb\.(cc|h)$|\.g\.cs$|Grpc\.(cs|java)$",
                r"|OuterClass\.java$|\.pb\.swift$|\.(g|freezed|pb|pbgrpc|chopper)\.dart$",
                r"|\.generated\.rs$",
            ))
            .expect("constant pattern")
        })
        .is_match(path)
}

pub fn qualified(symbol: &str) -> bool {
    symbol.contains(['.', '/']) || symbol.contains("::")
}

fn parts(symbol: &str) -> Vec<&str> {
    symbol
        .split("::")
        .flat_map(|s| s.split(['.', '/']))
        .filter(|s| !s.is_empty())
        .collect()
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

pub fn matches(n: &Symbol, symbol: &str) -> bool {
    if n.name == symbol || (n.kind == "file" && stem(&n.name) == symbol) {
        return true;
    }
    // `group:artifact` of Maven and `:a:b` of Gradle.
    if n.kind == "module" && symbol.contains(':') {
        let own = n.detail.qualified_name.trim_start_matches(':');
        if !own.is_empty() && own == symbol.trim_start_matches(':') {
            return true;
        }
    }
    if !qualified(symbol) {
        return false;
    }
    let parts = parts(symbol);
    let Some((last, owners)) = parts.split_last().filter(|(_, o)| !o.is_empty()) else {
        return false;
    };
    if n.name != *last {
        // The attribute can change the namespace as well.
        return n.makes(last);
    }
    if n.detail.qualified_name.contains(&parts.join("::")) {
        return true;
    }
    // Rust modules and Python packages exist only in the file path.
    let mut hints = owners
        .iter()
        .filter(|p| !matches!(**p, "crate" | "super" | "self"))
        .peekable();
    hints.peek().is_some()
        && hints.all(|hint| n.file.split('/').any(|s| s == *hint || stem(s) == *hint))
}

/// The modules of a build by `group:artifact` or `:a:b`.
fn modules(catalog: &Catalog, symbol: &str) -> Outcome<Vec<Symbol>> {
    let Some((_, name)) = symbol.rsplit_once(':').filter(|_| !symbol.contains("::")) else {
        return Ok(Vec::new());
    };
    let mut rows = catalog.named(name)?;
    rows.retain(|n| n.kind == "module" && matches(n, symbol));
    Ok(rows)
}

/// Search, then retry with the last part of a qualified name.
fn candidates(catalog: &Catalog, symbol: &str) -> Outcome<Vec<Symbol>> {
    let find = |q: &str| catalog.search(q, 50, &Filter::default());
    let known = modules(catalog, symbol)?;
    if !known.is_empty() {
        return Ok(known);
    }
    let mut rows = find(symbol)?;
    if rows.is_empty() && qualified(symbol) {
        if let Some(tail) = parts(symbol).last().filter(|t| **t != symbol) {
            rows = find(tail)?;
        }
    }
    Ok(rows.into_iter().map(|(n, _)| n).collect())
}

/// Files set aside come after generated ones, and those after all others.
pub fn last(catalog: &Catalog, path: &str) -> (bool, bool) {
    (catalog.aside().holds(path), generated(path))
}

/// Every definition of a name, for `node`. Empty when nothing matches.
pub fn definitions(catalog: &Catalog, symbol: &str) -> Outcome<Vec<Symbol>> {
    let mut found = if qualified(symbol) {
        let mut rows = candidates(catalog, symbol)?;
        rows.retain(|n| matches(n, symbol));
        rows
    } else {
        let mut exact = catalog.named(symbol)?;
        if exact.is_empty() {
            exact = modules(catalog, symbol)?;
        }
        if exact.is_empty() {
            let fuzzy = catalog.search(symbol, 10, &Filter::default())?;
            return Ok(fuzzy.into_iter().take(1).map(|(n, _)| n).collect());
        }
        exact
    };
    found.sort_by_key(|n| last(catalog, &n.file));
    Ok(found)
}

/// Matches to aggregate for callers, callees and impact, with a note.
pub fn all(catalog: &Catalog, symbol: &str) -> Outcome<(Vec<Symbol>, String)> {
    static OPTION: OnceLock<Regex> = OnceLock::new();
    let option =
        OPTION.get_or_init(|| Regex::new(r"^[a-z][\w'-]*(?:\.[\w'-]+)+$").expect("pattern"));
    if option.is_match(symbol) {
        // Nix declares `options.<path>` and writes longer paths below it.
        let mut hits = catalog.named(&format!("options.{symbol}"))?;
        hits.extend(catalog.named(symbol)?);
        hits.extend(catalog.prefixed(&format!("{symbol}."), 12)?);
        let mut seen = HashSet::new();
        hits.retain(|n| n.detail.language == "nix" && seen.insert(n.id.clone()));
        if !hits.is_empty() {
            hits.truncate(10);
            return Ok((hits, String::new()));
        }
    }
    let mut rows = candidates(catalog, symbol)?;
    let exact = rows.iter().filter(|n| matches(n, symbol)).count();
    if exact == 0 {
        rows.truncate(1);
    } else {
        rows.retain(|n| matches(n, symbol));
    }
    if rows.len() <= 1 {
        return Ok((rows, String::new()));
    }
    rows.sort_by_key(|n| last(catalog, &n.file));
    let places: Vec<String> = rows
        .iter()
        .map(|n| format!("{} at {}:{}", n.shown_kind(), n.file, n.line))
        .collect();
    let note = format!(
        "\n\n> **Note:** Aggregated results across {} symbols named \"{symbol}\": {}",
        rows.len(),
        places.join(", ")
    );
    Ok((rows, note))
}

/// One group per definition, so unrelated classes that share a name stay
/// apart. The flag tells whether `file` matched none of them.
pub fn group(nodes: Vec<Symbol>, file: Option<&str>) -> (Vec<Vec<Symbol>>, bool) {
    let mut pool = nodes;
    let mut unmatched = false;
    if let Some(file) = file.filter(|f| !f.is_empty()) {
        let wanted = file.strip_prefix("./").unwrap_or(file);
        if pool.iter().any(|n| n.file.ends_with(wanted)) {
            pool.retain(|n| n.file.ends_with(wanted));
        } else {
            unmatched = true;
        }
    }
    let mut groups: Vec<Vec<Symbol>> = Vec::new();
    for n in pool {
        let same = |g: &&mut Vec<Symbol>| {
            g[0].file == n.file && g[0].detail.qualified_name == n.detail.qualified_name
        };
        match groups.iter_mut().find(same) {
            Some(g) => g.push(n),
            None => groups.push(vec![n]),
        }
    }
    (groups, unmatched)
}
