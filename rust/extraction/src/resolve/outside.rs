// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which Java, Kotlin, Scala, Go and Rust files need new links. In the first three, those of a
//! file depend on its group (`Snapshot::jvm`), on what other files declare and on what the
//! jars of libraries give. In Go they depend on declarations and on where modules live,
//! and in Rust on declarations and on the names of crates.
use crate::jars::{Jar, Set};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock, Weak,
    },
};

/// What the links that are kept saw of the libraries.
#[derive(Default)]
pub(super) struct Outside {
    /// `java::index::Tables::outside`
    pub outside: u64,
    pub(super) jars: Vec<Weak<Jar>>,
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

/// What the links of Go files that are kept saw of all files.
#[derive(Default)]
pub(super) struct Modules {
    /// `go::Tables::modules`
    pub outside: u64,
    /// `go::Tables::imported`
    pub names: HashMap<String, String>,
}

/// What one run knows before it links, and what it linked.
#[derive(Default)]
pub(super) struct Run {
    before: OnceLock<(u64, HashSet<usize>)>,
    done: OnceLock<(u64, HashSet<usize>)>,
    /// Set if a limit cut short what the links are. Then they depend on all files.
    limited: AtomicBool,
    /// `Modules::names`
    pub names: OnceLock<HashMap<String, String>>,
}

impl Run {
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

    pub fn limit(&self) {
        self.limited.store(true, Ordering::Relaxed);
    }

    pub fn limited(&self) -> bool {
        self.limited.load(Ordering::Relaxed)
    }

    pub fn done(&self) -> Option<&(u64, HashSet<usize>)> {
        self.done.get()
    }
}
