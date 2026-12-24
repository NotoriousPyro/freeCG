// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The libraries that the build files of a project name with an exact version. Nothing is
//! run: a version that a program makes, a range and one that comes from elsewhere are left
//! out.

use crate::files::Files;
use crate::local::Extractor;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

/// Group, name and version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Library {
    pub group: String,
    pub name: String,
    pub version: String,
}

const MAX_FILE: usize = 2 << 20;

fn regex(text: &str) -> Regex {
    Regex::new(text).expect("the pattern is fixed")
}

macro_rules! pattern {
    ($name:ident, $text:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| regex($text));
    };
}

pattern!(
    COORDINATES,
    r#"["']([\w.\-]+):([\w.\-]+):([^"':@\s]+)(?:@\w+)?["']"#
);
pattern!(
    PARTS,
    r#"group\s*[:=]\s*["']([\w.\-]+)["']\s*,\s*name\s*[:=]\s*["']([\w.\-]+)["']\s*,\s*version\s*[:=]\s*["']([^"']+)["']"#
);
pattern!(
    SET,
    r#"(?m)([A-Za-z_][\w.]*)(?:["']\])?\s*(?::\s*String\s*)?(?::=|=|\bby\s+extra\()\s*["']([\w.\-+]+)["']"#
);
pattern!(
    PROPERTY,
    r"(?m)^[ \t]*([\w.\-]+)[ \t]*[=:][ \t]*([\w.\-+]+)[ \t]*$"
);
pattern!(FILLED, r"^\$\{?([A-Za-z_][\w.]*)\}?$");
pattern!(LOCKED, r"(?m)^([\w.\-]+):([\w.\-]+):([\w.\-+]+)=");
pattern!(
    CHECKED,
    r#"<component\s+group="([\w.\-]+)"\s+name="([\w.\-]+)"\s+version="([\w.\-+]+)""#
);
pattern!(
    SBT,
    r#""([\w.\-]+)"\s*(%{1,3})\s*"([\w.\-]+)"\s*%\s*(?:"([\w.\-+]+)"|([A-Za-z_][\w.]*))"#
);
pattern!(
    MILL,
    r#"(?:ivy|mvn)"([\w.\-]+)(:{1,3})([\w.\-]+):{1,2}([^":;\s]+)"#
);
pattern!(TOML_LINE, r#"^\s*(?:"([^"]+)"|([\w.\-]+))\s*=\s*(.+)$"#);
pattern!(
    TOML_KEY,
    r#"\b(module|group|name|version|ref|strictly)\s*(?:\.\s*(ref|strictly)\s*)?=\s*["']([^"']+)["']"#
);

/// An exact version. Ranges, `latest.release` and `1.+` are none.
fn exact(version: &str) -> bool {
    version.len() < 128
        && version.starts_with(|c: char| c.is_ascii_alphanumeric())
        && version.contains(|c: char| c.is_ascii_digit())
        && !version.ends_with('+')
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// A part of a path in a cache. It must not lead out of it, as `..`, `C:` or `\\server` do.
fn part(text: &str) -> bool {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '+');
    text.len() < 256
        && text
            .split('.')
            .all(|p| !p.is_empty() && p.chars().all(plain))
}

#[derive(Default)]
struct Found {
    libraries: BTreeSet<Library>,
    /// Values by name. `None` if two files give different ones.
    values: HashMap<String, Option<String>>,
}

impl Found {
    fn add(&mut self, group: &str, name: &str, version: &str) {
        if part(group) && part(name) && exact(version) && part(version) {
            self.libraries.insert(Library {
                group: group.into(),
                name: name.into(),
                version: version.into(),
            });
        }
    }

    fn set(&mut self, name: &str, value: &str) {
        let short = name.rsplit('.').next().unwrap_or(name);
        for name in BTreeSet::from([name, short]) {
            let known = self.values.entry(name.to_owned());
            let known = known.or_insert_with(|| Some(value.to_owned()));
            if known.as_deref() != Some(value) {
                *known = None;
            }
        }
    }

    fn value(&self, name: &str) -> Option<String> {
        let short = || self.values.get(name.rsplit('.').next()?);
        self.values.get(name).or_else(short)?.clone()
    }

    /// A version as written, or the value of the variable that it is.
    fn version(&self, text: &str) -> Option<String> {
        match FILLED.captures(text) {
            Some(found) => self.value(&found[1]),
            None => Some(text.to_owned()),
        }
    }

    fn catalog(&mut self, text: &str) {
        let mut versions = HashMap::new();
        let mut open = Vec::new();
        let mut section = "";
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix('[') {
                section = name.split(']').next().unwrap_or_default().trim();
                continue;
            }
            let Some(entry) = TOML_LINE.captures(line).filter(|_| !line.starts_with('#')) else {
                continue;
            };
            let name = entry.get(1).or(entry.get(2)).map_or("", |m| m.as_str());
            let value = entry[3].to_owned();
            let first = value
                .trim_start()
                .get(1..)
                .and_then(|v| v.split(['"', '\'']).next());
            let plain = value.starts_with(['"', '\'']);
            match section {
                "versions" if plain => {
                    versions.insert(name.to_owned(), first.unwrap_or_default().to_owned());
                }
                "versions" => {
                    let strict = TOML_KEY.captures_iter(&value).find(|k| &k[1] == "strictly");
                    if let Some(strict) = strict {
                        versions.insert(name.to_owned(), strict[3].to_owned());
                    }
                }
                "libraries" if plain => {
                    let parts: Vec<_> = first.unwrap_or_default().split(':').collect();
                    if let [group, name, version] = parts[..] {
                        self.add(group, name, version);
                    }
                }
                "libraries" => open.push(value),
                _ => {}
            }
        }
        for value in open {
            let (mut group, mut name, mut version) = (String::new(), String::new(), None);
            for key in TOML_KEY.captures_iter(&value) {
                let text = key[3].to_owned();
                match (&key[1], key.get(2).map(|m| m.as_str())) {
                    ("module", _) => {
                        if let Some((a, b)) = text.split_once(':') {
                            (group, name) = (a.to_owned(), b.to_owned());
                        }
                    }
                    ("group", _) => group = text,
                    ("name", _) => name = text,
                    ("version", Some("ref")) | ("ref", _) => version = versions.get(&text).cloned(),
                    ("version" | "strictly", _) => version = Some(text),
                    _ => {}
                }
            }
            self.add(&group, &name, &version.unwrap_or_default());
        }
    }

    fn gradle(&mut self, text: &str) {
        for found in COORDINATES
            .captures_iter(text)
            .chain(PARTS.captures_iter(text))
        {
            if let Some(version) = self.version(&found[3]) {
                self.add(&found[1], &found[2], &version);
            }
        }
    }

    /// The suffixes that Scala gives to the name of a library, as far as they are known.
    fn scala(&mut self, text: &str, suffix: Option<&str>) {
        for found in SBT.captures_iter(text) {
            let version = match (found.get(4), found.get(5)) {
                (Some(version), _) => Some(version.as_str().to_owned()),
                (_, Some(name)) => self.value(name.as_str()),
                _ => None,
            };
            self.cross(&found[1], &found[3], version, found[2].len() > 1, suffix);
        }
        for found in MILL.captures_iter(text) {
            let version = self.version(&found[4]);
            self.cross(&found[1], &found[3], version, found[2].len() > 1, suffix);
        }
    }

    fn cross(
        &mut self,
        group: &str,
        name: &str,
        version: Option<String>,
        crossed: bool,
        suffix: Option<&str>,
    ) {
        let version = version.unwrap_or_default();
        match (crossed, suffix) {
            (false, _) => self.add(group, name, &version),
            (true, Some(suffix)) => self.add(group, &format!("{name}_{suffix}"), &version),
            _ => {}
        }
    }
}

/// `2.13` for Scala 2.13.16 and `3` for Scala 3.
fn suffix(version: &str) -> Option<&str> {
    let mut dots = version.match_indices('.').map(|(at, _)| at);
    match version.starts_with("3.") {
        true => Some("3"),
        false => {
            dots.next()?;
            Some(&version[..dots.next()?])
        }
    }
}

/// The libraries that these build files name, given by path and text.
/// Of a library in several versions the newest counts.
pub fn libraries(files: &[(String, String)]) -> Vec<Library> {
    let mut found = Found::default();
    let files = files.iter().filter(|(_, text)| text.len() <= MAX_FILE);
    let of = |ends: &'static [&'static str]| {
        let own = move |f: &&(String, String)| ends.iter().any(|end| f.0.ends_with(end));
        files.clone().filter(own)
    };
    for (_, text) in of(&["gradle.properties"]) {
        for set in PROPERTY.captures_iter(text) {
            found.set(&set[1], &set[2]);
        }
    }
    for (_, text) in of(&[".gradle", ".gradle.kts", ".sbt", ".sc", ".mill", ".scala"]) {
        for set in SET.captures_iter(text) {
            found.set(&set[1], &set[2]);
        }
    }
    for (_, text) in of(&[".versions.toml"]) {
        found.catalog(text);
    }
    for (_, text) in of(&[".gradle", ".gradle.kts"]) {
        found.gradle(text);
    }
    for (_, text) in of(&["gradle.lockfile"]) {
        for lock in LOCKED.captures_iter(text) {
            found.add(&lock[1], &lock[2], &lock[3]);
        }
    }
    for (_, text) in of(&["verification-metadata.xml"]) {
        for lock in CHECKED.captures_iter(text) {
            found.add(&lock[1], &lock[2], &lock[3]);
        }
    }
    let scala = found.value("scalaVersion");
    let suffix = scala.as_deref().and_then(suffix);
    for (_, text) in of(&[".sbt", ".sc", ".mill", ".scala"]) {
        found.scala(text, suffix);
    }
    let poms: Files = of(&["pom.xml"])
        .filter_map(|(path, text)| {
            let file = Extractor::Recovering.extract_for_resolution(path, "xml", text);
            Some((path.clone(), file.ok()?))
        })
        .collect();
    for [group, name, version] in crate::resolve::maven_libraries(&poms) {
        found.add(&group, &name, &version);
    }
    let mut newest: BTreeMap<(&str, &str), &Library> = BTreeMap::new();
    for library in &found.libraries {
        let known = newest.entry((&library.group, &library.name));
        let known = known.or_insert(library);
        if order(&library.version) > order(&known.version) {
            *known = library;
        }
    }
    newest.into_values().cloned().collect()
}

/// Numbers of a version, to compare it. One with a word such as `rc` comes before the
/// same one without.
fn order(version: &str) -> (Vec<u64>, bool, &str) {
    let numbers = version.split(['.', '-', '_', '+']);
    let numbers = numbers.map_while(|n| n.parse().ok()).collect();
    let last = version.to_ascii_lowercase();
    let release = ["jre", "android", "final", "ga", "release"]
        .iter()
        .any(|end| last.ends_with(end));
    let word = version.contains(|c: char| c.is_ascii_alphabetic());
    (numbers, release || !word, version)
}
