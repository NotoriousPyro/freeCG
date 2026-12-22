// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Common second pass for symbol search. Native text ranks remain backend specific.
use crate::{Error, Id, Result};

pub struct Candidate {
    pub id: Id,
    pub name: String,
    pub kind: String,
    pub path: String,
    pub relevance: f64,
}
pub fn terms(query: &str) -> Vec<&str> {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            !s.is_empty()
                && !matches!(
                    s.to_ascii_uppercase().as_str(),
                    "AND" | "OR" | "NOT" | "NEAR"
                )
        })
        .collect()
}
pub fn rank(rows: Vec<Candidate>, query: &str, limit: usize) -> Result<Vec<(Id, f64)>> {
    let lower = query.to_lowercase();
    let name_query: String = lower.split_whitespace().collect();
    let tokens = terms(&lower);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.relevance.is_finite() {
            return Err(Error::Corrupt);
        }
        let name = row.name.to_lowercase();
        let file = row.path.to_lowercase();
        let (dir, basename) = file.rsplit_once('/').unwrap_or(("", &file));
        let path_bonus: f64 = lower
            .split_whitespace()
            .map(|word| {
                let pieces = terms(word);
                let contains = |s: &str| pieces.iter().any(|p| s.contains(p));
                let file_score = if contains(basename) { 10.0 } else { 0.0 };
                file_score
                    + if contains(dir) {
                        5.0
                    } else if contains(&file) {
                        3.0
                    } else {
                        0.0
                    }
            })
            .sum();
        let name_bonus = if name == name_query {
            80.0
        } else if lower.split_whitespace().count() > 1
            && lower.split_whitespace().any(|s| s == name)
        {
            60.0
        } else if name.starts_with(&name_query) {
            (10.0
                + 30.0 * name_query.encode_utf16().count() as f64
                    / name.encode_utf16().count().max(1) as f64)
                .round()
        } else if tokens.len() > 1 && tokens.iter().all(|t| name.contains(t)) {
            15.0
        } else if name.contains(&name_query) {
            10.0
        } else {
            0.0
        };
        let kind_bonus = match row.kind.as_str() {
            "function" | "method" => 10,
            "interface" | "trait" | "route" | "protocol" => 9,
            "class" | "component" => 8,
            "struct" | "type_alias" => 6,
            "enum" => 5,
            "module" | "namespace" => 4,
            "field" | "property" | "constant" | "enum_member" => 3,
            "variable" => 2,
            "import" | "export" => 1,
            _ => 0,
        };
        out.push((
            row.id,
            row.relevance + path_bonus + name_bonus + f64::from(kind_bonus),
        ));
    }
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(limit);
    Ok(out)
}

// Terms within a qualified identifier form a phrase. Only the final token
// takes a prefix wildcard. Distinct query words are alternatives.
pub fn phrases(query: &str) -> Vec<Vec<&str>> {
    query
        .split_whitespace()
        .flat_map(|w| w.split("::"))
        .map(terms)
        .filter(|w| !w.is_empty())
        .collect()
}

/// Bounded Levenshtein on UTF-16 code units like the TypeScript oracle.
pub fn fuzzy_score(name: &str, query: &str) -> Option<f64> {
    let q: Vec<_> = query.to_lowercase().encode_utf16().collect();
    if !(3..=128).contains(&q.len()) {
        return None;
    }
    let cap = if q.len() <= 4 { 1 } else { 2 };
    let n: Vec<_> = name
        .to_lowercase()
        .encode_utf16()
        .take(q.len() + cap + 1)
        .collect();
    if n.len().abs_diff(q.len()) > cap {
        return None;
    }
    let mut prev: Vec<usize> = (0..=q.len()).collect();
    let mut next = prev.clone();
    for (i, c) in n.iter().enumerate() {
        next[0] = i + 1;
        for (j, t) in q.iter().enumerate() {
            next[j + 1] = (prev[j] + usize::from(c != t)).min(1 + next[j].min(prev[j + 1]));
        }
        if next.iter().all(|d| *d > cap) {
            return None;
        }
        std::mem::swap(&mut prev, &mut next);
    }
    let distance = prev[q.len()];
    (distance <= cap).then_some(1.0 / (1 + distance) as f64)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifiers_and_typos() {
        assert_eq!(
            phrases("g0_0 abc::foo.bar OR"),
            [vec!["g0", "0"], vec!["abc"], vec!["foo", "bar"]]
        );
        assert_eq!(fuzzy_score("target", "targte"), Some(1.0 / 3.0));
        assert_eq!(fuzzy_score("dog", "dig"), Some(0.5));
        assert_eq!(fuzzy_score("cat", "dig"), None);
    }
}
