// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

mod shape;
pub(super) use shape::{ambient, Shapes};

use super::{Hit, Names};
use crate::{files::FastMap, value::Value};
use std::{cmp::Reverse, collections::BTreeMap};

pub(super) fn choose<'a>(
    names: &Names<'a>,
    path: &str,
    language: &str,
    receiver: &str,
    method: &str,
) -> Option<Hit<'a>> {
    let first = receiver.chars().next()?;
    let candidates = names.get(method)?;
    let methods = candidates
        .iter()
        .copied()
        .filter(|n| n["kind"] == "method" && n["name"] == method);

    let on_class = |owner: &str| {
        let classes = names.get(owner)?;
        for local in [true, false] {
            for &class in classes {
                let Some(file) = class["filePath"].as_str() else {
                    continue;
                };
                if (file == path) != local
                    || class["language"] != language
                    || !matches!(
                        class["kind"].as_str(),
                        Some("class" | "struct" | "interface")
                    )
                {
                    continue;
                }
                if let Some(node) = methods.clone().find(|n| {
                    n["filePath"] == file
                        && n["qualifiedName"].as_str().is_some_and(|name| {
                            name.rsplit([':', '.']).filter(|s| !s.is_empty()).nth(1) == Some(owner)
                        })
                }) {
                    return Some(node);
                }
            }
        }
        None
    };
    if let Some(node) = on_class(receiver) {
        return Some(Hit {
            node,
            strategy: "qualified-name",
            confidence: 0.85,
        });
    }
    let instance = |node, confidence| Hit {
        node,
        strategy: "instance-method",
        confidence,
    };
    if first.is_ascii_lowercase() {
        let mut capitalized = receiver.to_owned();
        capitalized[..1].make_ascii_uppercase();
        if let Some(node) = on_class(&capitalized) {
            return Some(instance(node, 0.8));
        }
    }

    // A globally unique spelling still matches unrelated receivers,
    // including standard Map and Set calls. Keep these sites unresolved.
    None
}

/// Methods with one name in one language, by the words of their qualified name.
struct Pool<'a> {
    methods: Vec<&'a Value>,
    /// Declarations without a body. They do not make a method less certain.
    declared: Vec<bool>,
    words: FastMap<String, Vec<usize>>,
}

impl<'a> Pool<'a> {
    fn new(names: &Names<'a>, candidates: &[&'a Value], lang: &str) -> Option<Self> {
        if candidates.len() > 500 {
            return None;
        }
        let methods: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|n| n["kind"] == "method" && n["language"] == lang)
            .collect();
        let mut pool = Self {
            declared: (methods.iter())
                .map(|n| super::receiver::declared(names, n))
                .collect(),
            methods,
            words: FastMap::default(),
        };
        if pool.methods.len() > 1 {
            for (i, node) in pool.methods.iter().enumerate() {
                for word in words(node["qualifiedName"].as_str()?) {
                    let found = pool.words.entry(word).or_default();
                    if found.last() != Some(&i) {
                        found.push(i);
                    }
                }
            }
        }
        Some(pool)
    }
}

/// Method pools that calls with an ambiguous name have needed.
#[derive(Default)]
pub(super) struct Words<'a>(FastMap<(&'a str, &'a str), Option<Pool<'a>>>);

impl<'a> Words<'a> {
    // Keep legacy scores when a declared factory return independently
    // verifies the target. A score alone must never authorize a link.
    pub(super) fn corroborated(
        &mut self,
        names: &Names<'a>,
        path: &str,
        lang: &'a str,
        receiver: &str,
        method: &str,
        verified: &Value,
    ) -> Option<f64> {
        let (name, candidates) = names.get_key_value(method)?;
        let pool = self
            .0
            .entry((name, lang))
            .or_insert_with(|| Pool::new(names, candidates, lang))
            .as_ref()?;
        let counts = |i: usize| !pool.declared[i] || std::ptr::eq(pool.methods[i], verified);
        let mut counted = (0..pool.methods.len()).filter(|&i| counts(i));
        let first = counted.next()?;
        if counted.next().is_none() {
            return std::ptr::eq(pool.methods[first], verified).then_some(0.7);
        }
        let mut overlap = BTreeMap::new();
        for word in words(receiver) {
            for i in pool
                .words
                .get(&word)
                .into_iter()
                .flatten()
                .filter(|i| counts(**i))
            {
                *overlap.entry(*i).or_insert(0) += 1;
            }
        }
        // The first of the best candidates in lookup order.
        let score = |(i, overlap): &(usize, i32)| {
            let node = pool.methods[*i];
            (*overlap, node["filePath"] == path, Reverse(*i))
        };
        let (best, _) = overlap.into_iter().max_by_key(score)?;
        std::ptr::eq(pool.methods[best], verified).then_some(0.65)
    }
}

fn words(name: &str) -> Vec<String> {
    let mut result = Vec::new();
    for part in name.split(['.', ':', '_', '/', '\\', ' ']) {
        let b = part.as_bytes();
        let mut start = 0;
        for i in 1..b.len() {
            if b[i].is_ascii_uppercase()
                && (b[i - 1].is_ascii_lowercase()
                    || b[i - 1].is_ascii_uppercase()
                        && b.get(i + 1).is_some_and(u8::is_ascii_lowercase))
            {
                if i - start > 1 {
                    result.push(part[start..i].to_lowercase());
                }
                start = i;
            }
        }
        if b.len() - start > 1 {
            result.push(part[start..].to_lowercase());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::json;

    fn save(file: &str, owner: &str, language: &str) -> Value {
        json!({"kind":"method", "name":"save", "filePath":file, "language":language,
               "qualifiedName":format!("ns::{owner}::save")})
    }

    #[test]
    fn owner_segment_and_strategy_precedence() {
        let class = json!({"kind":"class","language":"typescript","filePath":"a.ts","name":"User"});
        let other = save("a.ts", "SuperUser", "typescript");
        let user = save("a.ts", "User", "typescript");
        let names = Names::from_iter([("User", vec![&class]), ("save", vec![&other, &user])]);
        for (receiver, strategy, confidence) in [
            ("User", "qualified-name", 0.85),
            ("user", "instance-method", 0.8),
        ] {
            let hit = choose(&names, "b.ts", "typescript", receiver, "save").unwrap();
            assert_eq!(hit.node, &user);
            assert_eq!((hit.strategy, hit.confidence), (strategy, confidence));
        }
    }

    #[test]
    fn bare_method_names_and_partial_word_overlap_are_insufficient() {
        let cache = save("cache.ts", "UserCache", "typescript");
        let store = save("store.ts", "UserStore", "typescript");
        let mut names = Names::from_iter([("save", vec![&cache])]);
        assert!(choose(&names, "caller.ts", "typescript", "other", "save").is_none());
        names.slot("save").push(&store);
        assert!(choose(&names, "store.ts", "typescript", "user", "save").is_none());
    }
}
