// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which files a script loads, and which files load it.

use crate::files::FastSet;
use std::sync::OnceLock;

#[derive(Default)]
pub(super) struct Loads {
    down: Vec<Vec<usize>>,
    up: Vec<Vec<usize>>,
    loaded: Vec<OnceLock<FastSet<usize>>>,
    around: Vec<OnceLock<FastSet<usize>>>,
}

fn reach(start: impl IntoIterator<Item = usize>, next: &[Vec<usize>]) -> FastSet<usize> {
    let mut open: Vec<_> = start.into_iter().collect();
    let mut seen: FastSet<usize> = open.iter().copied().collect();
    while let Some(at) = open.pop() {
        open.extend(next[at].iter().filter(|n| seen.insert(**n)));
    }
    seen
}

impl Loads {
    pub fn new(files: usize) -> Self {
        let mut loads = Self::default();
        loads.down.resize_with(files, Vec::new);
        loads.up.resize_with(files, Vec::new);
        loads.loaded.resize_with(files, OnceLock::new);
        loads.around.resize_with(files, OnceLock::new);
        loads
    }

    pub fn add(&mut self, from: usize, to: usize) {
        if from != to {
            self.down[from].push(to);
            self.up[to].push(from);
        }
    }

    pub fn sourced(&self, at: usize) -> bool {
        !self.up[at].is_empty()
    }

    /// The file and all that it loads.
    pub fn loaded(&self, at: usize) -> &FastSet<usize> {
        self.loaded[at].get_or_init(|| reach([at], &self.down))
    }

    /// The files that load this one, and all that they load.
    pub fn around(&self, at: usize) -> &FastSet<usize> {
        self.around[at].get_or_init(|| reach(reach([at], &self.up), &self.down))
    }
}
