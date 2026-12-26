// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Files that a query names. A path is the most exact thing that a query can
//! hold, so it is taken out before its parts are read as words or symbols.
use super::{
    super::tools::Outcome,
    graph::{callable, Graph, Subgraph},
    named::ranked_in,
    seeds::Seeds,
    text::{regex, space},
};
use std::collections::HashSet;

/// Files that one query may name.
const MOST: usize = 12;
/// Symbols that stand for a file in the ranking.
const SYMBOLS: usize = 6;

#[derive(Debug, PartialEq)]
pub struct Path {
    pub file: String,
    /// Lines that the query names, as in `a.rs:12` or `a.rs:12-30`.
    pub lines: Option<(u32, u32)>,
}

/// Take the paths out of a query. A path that several files end with stays.
pub fn take<'a>(files: impl Iterator<Item = &'a str> + Clone, query: &str) -> (Vec<Path>, String) {
    let mut found: Vec<Path> = Vec::new();
    let mut rest = query.to_owned();
    let quotes = |c: char| ",;()[]{}<>\"'`!?*=|".contains(c);
    let words = query.split(space);
    // A path can hold brackets, as in `app/[id]/page.tsx`.
    for word in words.flat_map(|w| std::iter::once(w).chain(w.split(quotes))) {
        if found.len() >= MOST {
            break;
        }
        let word = word.trim_matches(quotes).trim_end_matches(['.', ':']);
        let spot = regex!(r"^(.*?)(?::(\d{1,7})(?:-(\d{1,7}))?(?::\d+)?)?$");
        let Some(m) = spot.captures(word).filter(|m| m[1].contains(['.', '/'])) else {
            continue;
        };
        let text = m[1].replace('\\', "/");
        let Some(file) = one(files.clone(), text.trim_start_matches("./")) else {
            continue;
        };
        let line = |i: usize| m.get(i).and_then(|l| l.as_str().parse::<u32>().ok());
        let lines = line(2).map(|a| (a.max(1), line(3).unwrap_or(a).max(a).max(1)));
        rest = without(&rest, word);
        match found.iter_mut().find(|p| p.file == file) {
            Some(known) => known.lines = known.lines.or(lines),
            None => found.push(Path {
                file: file.into(),
                lines,
            }),
        }
    }
    (found, rest)
}

/// A text without the first place that has this word on its own. `job.py` is not in
/// `paint_job.py`.
pub fn without(text: &str, word: &str) -> String {
    let inner = |c: char| c.is_alphanumeric() || "_-/\\".contains(c);
    let alone = |at: usize| {
        let (before, after) = (&text[..at], &text[at + word.len()..]);
        !before.ends_with(|c| inner(c) || c == '.') && !after.starts_with(inner)
    };
    match text.match_indices(word).find(|(at, _)| alone(*at)) {
        Some((at, _)) => format!("{} {}", &text[..at], &text[at + word.len()..]),
        None => text.to_owned(),
    }
}

/// The only file that a path can mean.
fn one<'a>(files: impl Iterator<Item = &'a str>, text: &str) -> Option<&'a str> {
    // An absolute path ends with the path in the project.
    let absolute = text.starts_with('/') || text.get(1..3) == Some(":/");
    let ends = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|start| start.ends_with('/'))
    };
    let mut found: Option<&str> = None;
    let mut several = false;
    for file in files {
        if file == text {
            return Some(file);
        }
        if absolute {
            // The longest such file is the one that is meant.
            if ends(text, file) && found.is_none_or(|f| f.len() < file.len()) {
                found = Some(file);
            }
        } else if ends(file, text) {
            several |= found.is_some();
            found = Some(file);
        }
    }
    found.filter(|_| !several)
}

/// Let the named files lead the ranking, by the symbols that fit the query.
/// Gives these symbols.
pub fn lead(
    g: &Graph,
    query: &str,
    paths: &[Path],
    graph: &mut Subgraph,
    seeds: &mut Seeds,
) -> Outcome<HashSet<String>> {
    let mut chosen = HashSet::new();
    for path in paths {
        let symbols = g.catalog.in_file(&path.file)?;
        let mut best = ranked_in(query, path.lines, &symbols);
        if best.is_empty() {
            best = symbols.iter().filter(|n| callable(&n.kind)).collect();
        }
        for n in best.into_iter().take(SYMBOLS) {
            let n = g.adopt(n.clone());
            graph.nodes.insert(&n);
            seeds.all.insert(n.id.clone());
            seeds.first.push(n.id.clone());
            chosen.insert(n.id.clone());
        }
    }
    Ok(chosen)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILES: [&str; 6] = [
        "rules/Speed.R2.lean",
        "app/[id]/page.tsx",
        "a/index.ts",
        "b/index.ts",
        "src/watch.ts",
        "index.ts",
    ];

    type Found = (String, Option<(u32, u32)>);

    fn found(query: &str) -> (Vec<Found>, String) {
        let (paths, rest) = take(FILES.iter().copied(), query);
        let words: Vec<&str> = rest.split_whitespace().collect();
        let paths = paths.into_iter().map(|p| (p.file, p.lines)).collect();
        (paths, words.join(" "))
    }

    #[test]
    fn takes_paths_out_of_a_query() {
        for (query, file, rest) in [
            (
                "how does rules/Speed.R2.lean use IsFast",
                FILES[0],
                "how does use IsFast",
            ),
            ("Speed.R2.lean", FILES[0], ""),
            (
                "see `./app/[id]/page.tsx`, render",
                FILES[1],
                "see ` `, render",
            ),
            (r"C:\work\p\src\watch.ts run", FILES[4], "run"),
            ("a/index.ts", FILES[2], ""),
            ("(src/watch.ts)", FILES[4], "( )"),
        ] {
            assert_eq!(found(query), (vec![(file.into(), None)], rest.into()));
        }
        assert_eq!(found("watch.ts:7").0, [(FILES[4].into(), Some((7, 7)))]);
        let twice = found("src/watch.ts watch.ts:7-9").0;
        assert_eq!(twice, [(FILES[4].into(), Some((7, 9)))]);
        // Not a file, and symbols that only look like one.
        for query in ["x/index.ts", "Speed.R2", "and/or", "std::fs", "ts"] {
            assert_eq!(found(query), (vec![], query.into()));
        }
    }

    #[test]
    fn a_path_inside_of_a_longer_name_stays() {
        let files = ["a/job.py", "a/paint_job.py"];
        let (paths, rest) = take(files.iter().copied(), "job.py run paint_job.py paint");
        let words: Vec<&str> = rest.split_whitespace().collect();
        assert_eq!((paths.len(), words), (2, vec!["run", "paint"]));
    }

    #[test]
    fn leaves_a_path_that_several_files_end_with() {
        let files = ["a/mod.rs", "b/mod.rs"];
        assert_eq!(take(files.iter().copied(), "mod.rs run").0, []);
    }
}
