// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The files that each file requires, directly or through others.
//!
//! In many projects one file requires all others, and every test requires that one.
//! A list of its own for each file would then grow with the square of their number.
//! So files that require each other have one set, and a set has only what the largest
//! set below it lacks.

use std::collections::HashSet;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Reach {
    own: HashSet<usize>,
    rest: Option<Rc<Reach>>,
    len: usize,
}

impl Reach {
    fn levels(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |reach| reach.rest.as_deref())
    }

    pub fn contains(&self, file: usize) -> bool {
        self.levels().any(|reach| reach.own.contains(&file))
    }

    /// In no particular order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.levels().flat_map(|reach| reach.own.iter().copied())
    }

    pub fn len(&self) -> usize {
        self.len
    }

    fn new(mut own: HashSet<usize>, mut rest: Option<Rc<Self>>) -> Self {
        // Each level is far larger than the one above, so there are few.
        while let Some(next) = rest.take_if(|next| next.own.len() <= 2 * own.len()) {
            own.extend(&next.own);
            rest = next.rest.clone();
        }
        let len = own.len() + rest.as_ref().map_or(0, |rest| rest.len);
        Self { own, rest, len }
    }
}

/// What each file reaches, with itself, if it requires the files of `direct`.
pub(super) fn all(direct: &[Vec<usize>]) -> Vec<Rc<Reach>> {
    let (groups, of) = groups(direct);
    let mut sets: Vec<Rc<Reach>> = Vec::with_capacity(groups.len());
    for (at, group) in groups.iter().enumerate() {
        let below = |group: usize| {
            let files = groups[group].iter().flat_map(|&file| &direct[file]);
            files.map(|&file| of[file]).filter(move |&n| n != group)
        };
        // A group comes after all that it requires.
        let rest = below(at).max_by_key(|&n| sets[n].len);
        let rest = rest.map(|n| sets[n].clone());
        let mut own: HashSet<usize> = group.iter().copied().collect();
        let mut pending: Vec<usize> = below(at).collect();
        while let Some(next) = pending.pop() {
            let file = groups[next][0];
            if own.contains(&file) || rest.as_ref().is_some_and(|rest| rest.contains(file)) {
                continue;
            }
            own.extend(&groups[next]);
            pending.extend(below(next));
        }
        sets.push(Rc::new(Reach::new(own, rest)));
    }
    of.into_iter().map(|group| sets[group].clone()).collect()
}

/// Files that all require each other, after the groups that they require, and the group
/// of each file. This is the algorithm of Tarjan without recursion.
fn groups(direct: &[Vec<usize>]) -> (Vec<Vec<usize>>, Vec<usize>) {
    const NONE: usize = usize::MAX;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut of = vec![NONE; direct.len()];
    let mut number = vec![NONE; direct.len()];
    let mut low = vec![NONE; direct.len()];
    let (mut next, mut open) = (0, Vec::new());
    for start in 0..direct.len() {
        let mut path = Vec::new();
        if number[start] == NONE {
            path.push((start, 0));
        }
        while let Some((file, edge)) = path.last_mut() {
            let file = *file;
            if *edge == 0 {
                (number[file], low[file]) = (next, next);
                next += 1;
                open.push(file);
            }
            if let Some(&to) = direct[file].get(*edge) {
                *edge += 1;
                if number[to] == NONE {
                    path.push((to, 0));
                } else if of[to] == NONE {
                    low[file] = low[file].min(number[to]);
                }
                continue;
            }
            path.pop();
            if let Some((above, _)) = path.last() {
                low[*above] = low[*above].min(low[file]);
            }
            if low[file] == number[file] {
                let at = open.iter().rposition(|&n| n == file).unwrap_or(0);
                let group = open.split_off(at);
                for &file in &group {
                    of[file] = groups.len();
                }
                groups.push(group);
            }
        }
    }
    (groups, of)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(direct: &[Vec<usize>]) -> usize {
        let sets = all(direct);
        for (file, set) in sets.iter().enumerate() {
            let mut reached = HashSet::from([file]);
            let mut pending = vec![file];
            while let Some(next) = pending.pop() {
                pending.extend(direct[next].iter().copied().filter(|&n| reached.insert(n)));
            }
            assert_eq!(set.len(), reached.len());
            assert_eq!(set.iter().collect::<HashSet<_>>(), reached);
            assert!((0..direct.len()).all(|n| set.contains(n) == reached.contains(&n)));
        }
        let mut told = HashSet::new();
        let levels = sets.iter().flat_map(|set| set.levels());
        let levels = levels.filter(|level| told.insert(std::ptr::from_ref(*level)));
        levels.map(|level| level.own.len()).sum()
    }

    #[test]
    fn sets_are_those_of_a_search_from_each_file() {
        // A small generator, so that each run has the same graphs.
        let mut seed = 7u64;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % below
        };
        for files in [1, 2, 5, 12, 30] {
            for edges in [0, files / 2, files, files * 2] {
                for _ in 0..20 {
                    let mut direct = vec![Vec::new(); files];
                    for _ in 0..edges {
                        direct[random(files)].push(random(files));
                    }
                    check(&direct);
                }
            }
        }
    }

    #[test]
    fn many_files_share_what_they_require() {
        // Tests require a helper, which requires a library whose files require each other.
        let mut direct: Vec<Vec<usize>> = (0..1000).map(|i| vec![(i + 1) % 1000]).collect();
        direct.push(vec![0]);
        direct.extend((0..1000).map(|_| vec![1000]));
        assert!(check(&direct) < 5000);
        let chain: Vec<Vec<usize>> = (0..1000usize)
            .map(|i| i.checked_sub(1).into_iter().collect())
            .collect();
        assert!(check(&chain) < 50_000);
    }
}
