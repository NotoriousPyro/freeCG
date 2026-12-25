// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! On which references of a file do the links of other files depend? For each kind of
//! reference, half of the files lose them, and the links of the other half are compared.
//! face REPO [SEEDS]
use freecg_extraction::{
    files::Files,
    local::Extractor,
    parallel,
    resolve::{links_of, Hooks},
    value::Value,
};
use freecg_worktrees::inventory::language;
use std::collections::{BTreeMap, BTreeSet};

fn main() {
    let mut args = std::env::args().skip(1);
    let repo = args.next().expect("REPO");
    let seeds: u64 = args.next().map_or(2, |n| n.parse().unwrap());
    let list = std::process::Command::new("git")
        .args(["-C", &repo, "ls-files", "-z"])
        .output()
        .unwrap()
        .stdout;
    let paths: Vec<String> = String::from_utf8_lossy(&list)
        .split('\0')
        .filter(|p| language(p).is_some())
        .map(str::to_owned)
        .collect();
    let read = parallel::map(&paths, |path| {
        let text = std::fs::read_to_string(format!("{repo}/{path}")).ok()?;
        let facts = (Extractor::Native)
            .extract_for_resolution(path, language(path)?, &text)
            .ok()?;
        Some((path.clone(), facts))
    });
    let all: Vec<(String, Value)> = read.into_iter().flatten().collect();
    let whole: Files = all.iter().cloned().collect();
    let begin = std::time::Instant::now();
    let (expected, _) = links_of(&whole, None, &Hooks::default());
    println!(
        "{repo}: {} files, linked in {:?}",
        whole.len(),
        begin.elapsed()
    );
    let kinds: BTreeSet<String> = (all.iter())
        .flat_map(|(_, facts)| {
            facts["unresolvedReferences"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter_map(|site| site["referenceKind"].as_str().map(str::to_owned))
        .collect();
    println!("  kinds: {kinds:?}");
    let every: Vec<&str> = kinds.iter().map(String::as_str).collect();
    let mut sets: Vec<Vec<&str>> = every.iter().map(|kind| vec![*kind]).collect();
    sets.push(every);
    for gone_kinds in &sets {
        let mut lost: BTreeMap<String, usize> = BTreeMap::new();
        let mut shown = Vec::new();
        for seed in 0..seeds {
            for half in 0..2 {
                let gone = |i: usize| {
                    (((i as u64 + 1) * (2 * seed + 1)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40)
                        % 2
                        == half
                };
                let part: Files = (all.iter())
                    .map(|(path, facts)| {
                        let mut facts = facts.clone();
                        if gone(whole.position(path).unwrap()) {
                            let sites = facts["unresolvedReferences"].as_array();
                            let left = |site: &&Value| {
                                let kind = site["referenceKind"].as_str();
                                !kind.is_some_and(|kind| gone_kinds.contains(&kind))
                            };
                            let left: Vec<Value> =
                                sites.into_iter().flatten().filter(left).cloned().collect();
                            facts["unresolvedReferences"] = left.into();
                        }
                        (path.clone(), facts)
                    })
                    .collect();
                let (links, _) = links_of(&part, None, &Hooks::default());
                for i in (0..whole.len()).filter(|i| !gone(*i)) {
                    if links.edges[i] != expected.edges[i] {
                        let path = whole.at(i).0;
                        *lost
                            .entry(language(path).unwrap_or("?").into())
                            .or_default() += 1;
                        if shown.len() < 3 {
                            let (a, b) = (&expected.edges[i], &links.edges[i]);
                            let odd = a
                                .iter()
                                .find(|l| !b.contains(l))
                                .or_else(|| b.iter().find(|l| !a.contains(l)));
                            shown.push(format!("{path}: {} to {}, {odd:?}", a.len(), b.len()));
                        }
                    }
                }
            }
        }
        println!("  without {gone_kinds:?}: {lost:?}");
        for line in shown {
            println!("    {}", line.chars().take(420).collect::<String>());
        }
    }
}
