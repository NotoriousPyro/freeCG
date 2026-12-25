// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files a file sees through its includes. Sets are found when they are asked for,
//! from those of the files next to it. Files that include each other share theirs.
use std::sync::{Arc, OnceLock};

/// A set of files, one bit for each file of the project.
#[derive(Default)]
pub(in crate::resolve) struct Set {
    words: Vec<u64>,
    len: usize,
}

impl Set {
    pub fn contains(&self, file: usize) -> bool {
        let word = self.words.get(file / 64);
        word.is_some_and(|word| word >> (file % 64) & 1 == 1)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// The files in order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        let words = self
            .words
            .iter()
            .enumerate()
            .filter(|(_, word)| **word != 0);
        words.flat_map(|(at, word)| {
            let bits = (0..64).filter(move |bit| word >> bit & 1 == 1);
            bits.map(move |bit| at * 64 + bit)
        })
    }

    fn of(files: &[usize], others: &[Arc<Self>], size: usize) -> Arc<Self> {
        let mut words = vec![0; size.div_ceil(64)];
        for other in others {
            for (word, more) in words.iter_mut().zip(&other.words) {
                *word |= more;
            }
        }
        for file in files {
            words[file / 64] |= 1 << (file % 64);
        }
        let len = words.iter().map(|word: &u64| word.count_ones() as usize);
        let len = len.sum();
        Arc::new(Self { words, len })
    }
}

/// Files that include each other, or one alone.
#[derive(Default)]
struct Ring {
    files: Vec<usize>,
    includes: Vec<usize>,
    includers: Vec<usize>,
    reach: OnceLock<Arc<Set>>,
    context: OnceLock<Arc<Set>>,
}

#[derive(Default)]
pub(in crate::resolve) struct Includes {
    ring: Vec<usize>,
    rings: Vec<Ring>,
}

impl Includes {
    /// From the files that each file includes.
    pub fn new(targets: &[Vec<usize>]) -> Self {
        let (ring, count) = rings(targets);
        let mut rings: Vec<Ring> = (0..count).map(|_| Ring::default()).collect();
        for (file, own) in ring.iter().enumerate() {
            rings[*own].files.push(file);
            for other in targets[file].iter().map(|to| ring[*to]) {
                if other != *own {
                    rings[*own].includes.push(other);
                    rings[other].includers.push(*own);
                }
            }
        }
        for own in &mut rings {
            for list in [&mut own.includes, &mut own.includers] {
                list.sort_unstable();
                list.dedup();
            }
        }
        Self { ring, rings }
    }

    /// Files that a file includes, directly or not, and itself.
    pub fn reach(&self, file: usize) -> Arc<Set> {
        self.reach_of(self.ring[file])
    }

    fn reach_of(&self, at: usize) -> Arc<Set> {
        let ring = &self.rings[at];
        let find = || {
            let others: Vec<_> = ring.includes.iter().map(|at| self.reach_of(*at)).collect();
            Set::of(&ring.files, &others, self.ring.len())
        };
        // Most files are included by none, and only their own code asks for these.
        if ring.includers.is_empty() {
            return find();
        }
        ring.reach.get_or_init(find).clone()
    }

    /// Whether `other` is in the reach of `file`.
    pub fn reaches(&self, file: usize, other: usize) -> bool {
        let (at, to) = (self.ring[file], self.ring[other]);
        let includes = &self.rings[at].includes;
        at == to || includes.iter().any(|at| self.reach_of(*at).contains(other))
    }

    /// What is visible where a file is included: all that its includers see, and theirs.
    pub fn context(&self, file: usize) -> Arc<Set> {
        self.context_of(self.ring[file])
    }

    fn context_of(&self, at: usize) -> Arc<Set> {
        let ring = &self.rings[at];
        if ring.includers.is_empty() {
            return self.reach_of(at);
        }
        let find = || {
            let includers = ring.includers.iter();
            let mut others: Vec<_> = includers.map(|at| self.context_of(*at)).collect();
            others.push(self.reach_of(at));
            Set::of(&[], &others, self.ring.len())
        };
        ring.context.get_or_init(find).clone()
    }
}

/// The ring of each file, and how many there are (Tarjan, without recursion).
fn rings(targets: &[Vec<usize>]) -> (Vec<usize>, usize) {
    const NEW: usize = usize::MAX;
    let mut ring = vec![NEW; targets.len()];
    let (mut order, mut low) = (vec![NEW; targets.len()], vec![0; targets.len()]);
    let (mut next, mut count) = (0, 0);
    let mut open = Vec::new();
    let mut path: Vec<(usize, usize)> = Vec::new();
    for start in 0..targets.len() {
        if order[start] != NEW {
            continue;
        }
        path.push((start, 0));
        while let Some((file, at)) = path.pop() {
            if at == 0 {
                (order[file], low[file]) = (next, next);
                next += 1;
                open.push(file);
            }
            if let Some(&to) = targets[file].get(at) {
                path.push((file, at + 1));
                if order[to] == NEW {
                    path.push((to, 0));
                } else if ring[to] == NEW {
                    low[file] = low[file].min(order[to]);
                }
                continue;
            }
            if low[file] == order[file] {
                while let Some(own) = open.pop() {
                    ring[own] = count;
                    if own == file {
                        break;
                    }
                }
                count += 1;
            }
            if let Some((above, _)) = path.last() {
                low[*above] = low[*above].min(low[file]);
            }
        }
    }
    (ring, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn sets_are_those_of_a_walk() {
        let mut seed = 7_u64;
        let mut random = |below: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(11);
            (seed >> 33) as usize % below
        };
        for size in [1, 5, 70, 150] {
            let targets: Vec<Vec<usize>> = (0..size)
                .map(|_| (0..random(3)).map(|_| random(size)).collect())
                .collect();
            let mut from = vec![Vec::new(); size];
            for (file, list) in targets.iter().enumerate() {
                list.iter().for_each(|to| from[*to].push(file));
            }
            let walk = |start: BTreeSet<usize>, next: &[Vec<usize>]| {
                let mut open: Vec<usize> = start.iter().copied().collect();
                let mut seen = start;
                while let Some(file) = open.pop() {
                    let more = next[file].iter().filter(|to| seen.insert(**to));
                    open.extend(more);
                }
                seen
            };
            let includes = Includes::new(&targets);
            for file in 0..size {
                let reach = walk([file].into(), &targets);
                let found = includes.reach(file);
                assert!(found.iter().eq(reach.iter().copied()));
                assert_eq!(found.len(), reach.len());
                assert!((0..size).all(|to| includes.reaches(file, to) == reach.contains(&to)));
                let context = walk(walk([file].into(), &from), &targets);
                assert!(includes.context(file).iter().eq(context));
            }
        }
    }
}
