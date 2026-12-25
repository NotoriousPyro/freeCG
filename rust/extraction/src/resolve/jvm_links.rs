// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which Java, Kotlin and Scala files need new links. Those of a file depend on its group
//! (`Snapshot::jvm`), on what other files declare and on what the jars of libraries give.
use crate::jars::{Jar, Set};
use std::{
    collections::HashSet,
    sync::{Arc, OnceLock, Weak},
};

/// What the links that are kept saw of the libraries.
#[derive(Default)]
pub(super) struct Outside {
    /// `java::index::Tables::outside`
    pub outside: u64,
    jars: Vec<Weak<Jar>>,
}

impl Outside {
    pub fn new(outside: u64, set: &Set) -> Self {
        let jars = set.0.iter().map(Arc::downgrade).collect();
        Self { outside, jars }
    }

    /// Whether these are the jars from before.
    pub fn same(&self, set: &Set) -> bool {
        let same = |(old, new): (&Weak<Jar>, &Arc<Jar>)| old.as_ptr() == Arc::as_ptr(new);
        self.jars.len() == set.0.len() && self.jars.iter().zip(&set.0).all(same)
    }
}

/// What one run knows before it links, and what it linked.
#[derive(Default)]
pub(super) struct Turn {
    before: OnceLock<(u64, HashSet<usize>)>,
    done: OnceLock<(u64, HashSet<usize>)>,
}

impl Turn {
    /// The files with links that were made while the libraries gave `outside`.
    pub fn start(&self, outside: u64, files: HashSet<usize>) {
        let _ = self.before.set((outside, files));
    }

    /// The files whose links still hold.
    pub fn known(&self, outside: u64) -> HashSet<usize> {
        let before = self.before.get().filter(|(old, _)| *old == outside);
        before.map(|(_, files)| files.clone()).unwrap_or_default()
    }

    pub fn linked(&self, outside: u64, files: HashSet<usize>) {
        let _ = self.done.set((outside, files));
    }

    pub fn done(&self) -> Option<&(u64, HashSet<usize>)> {
        self.done.get()
    }
}
