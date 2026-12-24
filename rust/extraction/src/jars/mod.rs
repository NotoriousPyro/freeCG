// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Types of libraries outside of the project, for Java, Kotlin and Scala.
//!
//! A jar that a build has downloaded is read once into lines of text (`class`). For a
//! project only the classes and members that its code can reach become facts: those that
//! it imports, their supertypes, and what the members that it names give back. They tell
//! the types of expressions and are never a target.

pub mod caches;
mod class;
mod facts;
pub mod named;
mod signature;
pub mod store;
mod zip;

pub(crate) use facts::{reach, Sort, Wanted};

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

/// Bytes of text for one jar.
const MAX_TEXT: usize = 96 << 20;

/// What the classes of one jar declare.
pub struct Jar {
    text: String,
    classes: HashMap<String, Range<usize>>,
    /// Classes that nothing contains, and those with functions of Kotlin files.
    packages: HashMap<String, (Vec<String>, Vec<String>)>,
}

impl Jar {
    /// Read a jar. `None` if it is none, or too large.
    pub fn read(path: &Path) -> Option<Self> {
        let mut text = String::new();
        zip::classes(path, |bytes| {
            if text.len() < MAX_TEXT {
                let before = text.len();
                if class::read(bytes, &mut text).is_none() {
                    text.truncate(before);
                }
            }
        })?;
        (text.len() < MAX_TEXT).then(|| Self::of(text))
    }

    /// The same from its lines.
    pub fn of(text: String) -> Self {
        let mut classes = HashMap::new();
        let mut packages: HashMap<String, (Vec<_>, Vec<_>)> = HashMap::new();
        let mut open: Option<(String, usize)> = None;
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            if line.starts_with('C') {
                if let Some((name, start)) = open.take() {
                    classes.entry(name).or_insert(start..at);
                }
                let mut parts = line.trim_end().split('\t');
                let sort = parts.next().unwrap_or_default();
                let name = parts.next().unwrap_or_default();
                let package = name.rsplit_once('/').map_or("", |n| n.0);
                if parts.next() == Some("-") {
                    let known = packages.entry(package.to_owned()).or_default();
                    match sort.contains('f') {
                        true => known.1.push(name.to_owned()),
                        false => known.0.push(name.to_owned()),
                    }
                }
                open = Some((name.to_owned(), at));
            }
            at += line.len();
        }
        if let Some((name, start)) = open {
            classes.entry(name).or_insert(start..at);
        }
        Self {
            text,
            classes,
            packages,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

/// The jars of a project. Of two with the same class, the first one counts.
#[derive(Clone, Default)]
pub struct Set(pub Vec<Arc<Jar>>);

impl Set {
    fn class(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find_map(|jar| Some(&jar.text[jar.classes.get(name)?.clone()]))
    }

    fn package(&self, name: &str) -> impl Iterator<Item = &(Vec<String>, Vec<String>)> {
        let name = name.to_owned();
        self.0.iter().filter_map(move |jar| jar.packages.get(&name))
    }

    /// Those jars that have none of the classes for which `own` holds. It gets the package
    /// with dots and the name.
    pub(crate) fn without(&self, own: impl Fn(&str, &str) -> bool) -> Self {
        let foreign = |jar: &&Arc<Jar>| {
            !jar.packages.iter().any(|(package, (classes, files))| {
                let package = package.replace('/', ".");
                let mut names = classes.iter().chain(files);
                let simple = |name: &String| own(&package, name.rsplit('/').next().unwrap_or(name));
                !package.is_empty() && names.any(simple)
            })
        };
        Self(self.0.iter().filter(foreign).cloned().collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests;
