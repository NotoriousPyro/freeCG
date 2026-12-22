// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Swift and Objective-C calls across the bridge (swift-objc-bridge.ts).
use super::{callable, text, unique, Context, Found};
use crate::server::re;
use std::collections::BTreeSet;

/// Cocoa names that nearly every class has.
const GENERIC: &[&str] = &[
    "init",
    "description",
    "debugDescription",
    "hash",
    "isEqual",
    "isEqualTo",
    "copy",
    "mutableCopy",
    "class",
    "self",
    "count",
    "length",
    "value",
    "name",
    "data",
    "string",
    "object",
    "add",
    "remove",
    "update",
    "load",
    "save",
    "reload",
    "cancel",
    "start",
    "stop",
    "pause",
    "resume",
    "close",
    "open",
    "show",
    "hide",
    "toString",
    "dealloc",
    "release",
    "retain",
    "autorelease",
];

/// Swift base names that could call a selector.
fn bases(selector: &str) -> BTreeSet<String> {
    let first = selector.split(':').next().unwrap_or_default();
    let mut names = BTreeSet::from([first.to_owned()]);
    if first.starts_with("initWith") {
        names.insert("init".into());
    }
    let preposition = re!(r"^([a-z][a-zA-Z0-9]*?)(?:With|For|By|In|On|At|From|To|Of|As)[A-Z]");
    if let Some(found) = preposition.captures(first) {
        names.insert(found[1].into());
    }
    if let Some(property) = first
        .strip_prefix("set")
        .filter(|_| selector.matches(':').count() == 1)
    {
        if property.starts_with(|c: char| c.is_ascii_uppercase()) {
            names.insert(property[..1].to_lowercase() + &property[1..]);
        }
    }
    names
}

impl<'a> Context<'a> {
    pub(super) fn swift_call(&self, name: &str) -> Found<'a> {
        let base = name.rsplit('.').next()?;
        if GENERIC.contains(&base) || self.named(base, "swift").any(callable) {
            return None;
        }
        // Two selectors that fit would need the argument labels of the call.
        let node = unique(self.labels.selectors(base))?;
        Some((node, Some(("framework", 0.6))))
    }

    pub(super) fn objc_call(&self, name: &str) -> Found<'a> {
        let selector = name.rsplit('.').next()?;
        if !selector.contains(':') {
            return None;
        }
        let [(path, id)] = self.exposed.get(selector)?.as_slice() else {
            return None;
        };
        Some((self.node(path, id)?, Some(("framework", 0.6))))
    }
}

/// Objective-C methods under every Swift name that could reach them.
pub(super) fn index<'a>(
    methods: impl Iterator<Item = &'a crate::value::Value>,
) -> std::collections::BTreeMap<String, Vec<&'a crate::value::Value>> {
    let mut index = std::collections::BTreeMap::<_, Vec<_>>::new();
    for method in methods {
        let selector = text(method, "name");
        for base in bases(selector) {
            if base != selector {
                index.entry(base).or_default().push(method);
            }
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::bases;

    #[test]
    fn selectors_map_to_every_swift_base_name() {
        let names = |s| bases(s).into_iter().collect::<Vec<_>>();
        assert_eq!(names("play"), ["play"]);
        assert_eq!(names("playWithSong:by:"), ["play", "playWithSong"]);
        assert_eq!(names("initWithName:age:"), ["init", "initWithName"]);
        assert_eq!(names("setName:"), ["name", "setName"]);
        assert_eq!(names("setName:age:"), ["setName"]);
        assert_eq!(names("objectForKey:"), ["object", "objectForKey"]);
    }
}
