// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files earlier commits changed for a problem like the one in a question. People
//! describe a problem in other words than the code, but often in those of a commit.
use super::words::{split, stem};
use freecg_worktrees::history::Commit;
use std::collections::HashMap;

/// Uses of a word in the title of a commit for each in the rest.
const TITLE: u32 = 2;
/// The most words of the rest that are read.
const REST: usize = 200;
/// The commits that fit best and count.
const BEST: usize = 50;
const SATURATION: f64 = 1.2;
const LENGTH: f64 = 0.75;

/// The words of all commits.
#[derive(Default)]
pub struct History {
    commits: Vec<(Vec<u32>, u32)>,
    files: Vec<String>,
    /// Commits and uses by stem.
    uses: HashMap<String, Vec<(u32, u32)>>,
    length: f64,
}

impl History {
    pub fn new(commits: Vec<Commit>) -> Self {
        let mut out = Self::default();
        let mut known = HashMap::new();
        let mut stems: HashMap<String, String> = HashMap::new();
        for commit in commits {
            let at = out.commits.len() as u32;
            let mut uses: HashMap<String, u32> = HashMap::new();
            let mut count = |text: &str, weight: u32, most: usize| {
                let (mut length, mut read) = (0, 0);
                split(text, |word| {
                    read += 1;
                    if read <= most {
                        let stem = match stems.get(word) {
                            Some(stem) => stem,
                            None => stems.entry(word.to_owned()).or_insert_with(|| stem(word)),
                        };
                        match uses.get_mut(stem) {
                            Some(n) => *n += weight,
                            None => drop(uses.insert(stem.clone(), weight)),
                        }
                        length += weight;
                    }
                });
                length
            };
            let (title, rest) = commit
                .message
                .split_once('\n')
                .unwrap_or((&commit.message, ""));
            let length = count(title, TITLE, usize::MAX) + count(rest, 1, REST);
            for (stem, n) in uses {
                out.uses.entry(stem).or_default().push((at, n));
            }
            let files = commit.files.into_iter().map(|file| {
                *known.entry(file).or_insert_with_key(|file| {
                    out.files.push(file.clone());
                    out.files.len() as u32 - 1
                })
            });
            out.commits.push((files.collect(), length));
            out.length += f64::from(length);
        }
        out
    }

    /// Files that the commits closest to these stems changed, with a score.
    pub(super) fn files(&self, stems: &[String]) -> Vec<(&str, f64)> {
        let total = self.commits.len() as f64;
        let average = (self.length / total.max(1.0)).max(1.0);
        let mut scores: HashMap<u32, f64> = HashMap::new();
        for found in stems.iter().filter_map(|stem| self.uses.get(stem)) {
            let hits = found.len() as f64;
            let rare = (1.0 + (total - hits + 0.5) / (hits + 0.5)).ln();
            for (commit, n) in found {
                let length = f64::from(self.commits[*commit as usize].1);
                let norm = SATURATION * (1.0 - LENGTH + LENGTH * length / average);
                let n = f64::from(*n);
                *scores.entry(*commit).or_default() += rare * n / (n + norm);
            }
        }
        let mut best: Vec<(u32, f64)> = scores.into_iter().collect();
        best.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        best.truncate(BEST);
        let mut sums: HashMap<u32, f64> = HashMap::new();
        for (commit, score) in best {
            let files = &self.commits[commit as usize].0;
            // One of many files is less likely the one that matters.
            let share = score * score / (files.len() as f64).sqrt();
            for file in files {
                *sums.entry(*file).or_default() += share;
            }
        }
        (sums.into_iter())
            .map(|(file, score)| (self.files[file as usize].as_str(), score))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_files_of_a_commit_with_the_same_words() {
        let commit = |message: &str, files: &[&str]| Commit {
            message: message.into(),
            files: files.iter().map(|f| f.to_string()).collect(),
        };
        let history = History::new(vec![
            commit("Update the release notes", &["notes.rs"]),
            commit("Fix a flickering screen", &["paint.rs", "main.rs"]),
            commit("Stop flicker\n\nThe screen was drawn twice", &["paint.rs"]),
        ]);
        let stems = ["screen", "flickers"].map(stem);
        let mut found = history.files(&stems);
        found.sort_by(|a, b| b.1.total_cmp(&a.1));
        let names: Vec<&str> = found.iter().map(|f| f.0).collect();
        assert_eq!(names, ["paint.rs", "main.rs"]);
        assert!(History::new(vec![]).files(&stems).is_empty());
    }
}
