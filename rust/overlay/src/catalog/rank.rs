// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Ranking rules ported from SpannerCG's src/search/query-utils.ts. Lengths are UTF-16
//! units, as in the reference.
use regex::Regex;
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
    sync::OnceLock,
};

macro_rules! regex {
    ($pattern:expr) => {{
        static CELL: OnceLock<Regex> = OnceLock::new();
        CELL.get_or_init(|| Regex::new($pattern).expect("constant pattern"))
    }};
}

pub fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(super) fn token(raw: &str) -> String {
    raw.to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect()
}

/// Names of the project as a whole, which say nothing about one symbol.
pub(super) fn project_names(root: &Path) -> HashSet<String> {
    let mut names = Vec::new();
    if let Ok(text) = std::fs::read_to_string(root.join("go.mod")) {
        if let Some(m) = regex!(r"(?m)^\s*module\s+(\S+)").captures(&text) {
            names.extend(m[1].rsplit('/').next().map(str::to_owned));
        }
    }
    if let Some(name) = std::fs::read(root.join("package.json"))
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .and_then(|v| v["name"].as_str().map(str::to_owned))
    {
        names.push(regex!(r"^@[^/]+/").replace(&name, "").into_owned());
    }
    names.extend(root.file_name().and_then(|n| n.to_str()).map(str::to_owned));
    names
        .iter()
        .map(|n| token(n))
        .filter(|n| n.len() >= 5)
        .collect()
}

const STOP_WORDS: &str = "the a an and or but in on at to for of with by from is it that this are
was be has had have do does did will would could should may might can shall not no all each every
how what where when who which why i me my we our you your he she they show give tell been done
made used using work works found also into then than just more some such over only out its so up
as if look need needs want happen happens affect affected break breaks failing implemented
implement code file files function method class type fix bug called";

pub fn stop_word(word: &str) -> bool {
    static WORDS: OnceLock<HashSet<&str>> = OnceLock::new();
    WORDS
        .get_or_init(|| STOP_WORDS.split_whitespace().collect())
        .contains(word)
}

/// `extractSearchTerms` without stems, in insertion order.
pub fn search_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |s: String| {
        if seen.insert(s.clone()) {
            out.push(s);
        }
    };
    for pattern in [
        regex!(
            r"(?-u:\b)([a-zA-Z][a-zA-Z0-9]*(?:[A-Z][a-z]+)+|[A-Z][a-z]+(?:[A-Z][a-z]*)+)(?-u:\b)"
        ),
        regex!(r"(?-u:\b)([a-zA-Z][a-zA-Z0-9]*(?:_[a-zA-Z0-9]+)+)(?-u:\b)"),
    ] {
        for m in pattern.find_iter(query).filter(|m| m.len() >= 3) {
            add(m.as_str().to_lowercase());
        }
    }
    let split = regex!("([a-z])([A-Z])").replace_all(query, "$1 $2");
    let split = regex!("([A-Z]+)([A-Z][a-z])").replace_all(&split, "$1 $2");
    for word in split.split(|c: char| !c.is_ascii_alphanumeric()) {
        let lower = word.to_lowercase();
        if lower.len() >= 3 && !stop_word(&lower) {
            add(lower);
        }
    }
    out
}

pub fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    let file = path.rsplit('/').next().unwrap_or(path);
    let lower_file = file.to_lowercase();
    lower_file.starts_with("test_")
        || lower_file.starts_with("test.")
        || regex!(r"[._-](test|tests|spec|specs)\.[a-z0-9]+$").is_match(&lower_file)
        || regex!(r"(?:Test|Tests|TestCase|Tester|Spec|Specs)\.[A-Za-z0-9]+$").is_match(file)
        || ["tests", "test", "__tests__", "spec", "specs", "testlib", "testing"]
            .iter()
            .any(|d| lower.contains(&format!("/{d}/")))
        || ["test/", "tests/", "spec/", "specs/"]
            .iter()
            .any(|d| lower.starts_with(d))
        || regex!(r"(?:^|/)[A-Za-z0-9]*(?:Test|Tests|Spec)/").is_match(path)
        || "integration sample samples example examples fixture fixtures benchmark benchmarks demo demos"
            .split(' ')
            .any(|d| lower.contains(&format!("/{d}/")) || lower.starts_with(&format!("{d}/")))
}

/// `scorePathRelevance` for one query. Splitting the query once matters when
/// hundreds of paths are scored against a long question.
pub struct Paths {
    words: Vec<Vec<String>>,
    tests: bool,
}

impl Paths {
    pub fn new(query: &str, projects: &HashSet<String>) -> Self {
        let all: Vec<&str> = query.split_whitespace().collect();
        let mut words: Vec<&str> = all
            .iter()
            .copied()
            .filter(|w| !projects.contains(&token(w)))
            .collect();
        if words.is_empty() {
            words = all;
        }
        Self {
            words: words.into_iter().map(search_terms).collect(),
            tests: words_about_tests(query) || query.trim().is_empty(),
        }
    }

    pub fn score(&self, path: &str) -> f64 {
        let lower = path.to_lowercase();
        // path.dirname gives "." for a bare file name.
        let (dir, file) = lower.rsplit_once('/').unwrap_or((".", &lower));
        let mut score = 0.0;
        for terms in &self.words {
            let within = |s: &str| terms.iter().any(|t| s.contains(t.as_str()));
            if within(file) {
                score += 10.0;
            }
            if within(dir) {
                score += 5.0;
            } else if within(&lower) {
                score += 3.0;
            }
        }
        if !self.tests && is_test_file(path) {
            score -= 15.0;
        }
        score
    }
}

/// Whether test files are wanted.
pub fn words_about_tests(query: &str) -> bool {
    let query = query.to_lowercase();
    query.contains("test") || query.contains("spec")
}

/// `getStemVariants` for a lowercase word, in the same order.
pub fn stems(word: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |s: String| {
        if s.len() >= 3 && s != word && !out.contains(&s) {
            out.push(s);
        }
    };
    let doubled = |base: &str| {
        let b = base.as_bytes();
        b.len() >= 2 && b[b.len() - 1] == b[b.len() - 2]
    };
    let long = word.len();
    if let Some(base) = word.strip_suffix("ing").filter(|_| long > 5) {
        add(base.into());
        add(format!("{base}e"));
        if doubled(base) {
            add(base[..base.len() - 1].into());
        }
    }
    if (word.ends_with("tion") || word.ends_with("sion")) && long > 5 {
        add(word[..long - 3].into());
    }
    if let Some(base) = word.strip_suffix("ment").filter(|_| long > 6) {
        add(base.into());
    }
    if long > 4 {
        if let Some(base) = word.strip_suffix("ies") {
            add(format!("{base}y"));
        } else if let Some(base) = word.strip_suffix("es") {
            add(base.into());
        } else if word.ends_with('s') && !word.ends_with("ss") {
            add(word[..long - 1].into());
        }
        if word.ends_with("ed") && !word.ends_with("eed") {
            add(word[..long - 1].into());
            add(word[..long - 2].into());
            if word.ends_with("ied") && long > 5 {
                add(format!("{}y", &word[..long - 3]));
            }
        }
        if let Some(base) = word.strip_suffix("er") {
            add(base.into());
            add(format!("{base}e"));
            if doubled(base) {
                add(base[..base.len() - 1].into());
            }
        }
    }
    out
}

/// `extractSearchTerms` with stems after the words.
pub fn stemmed_terms(query: &str) -> Vec<String> {
    let mut out = search_terms(query);
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for i in 0..out.len() {
        for stem in stems(&out[i]) {
            if !stop_word(&stem) && seen.insert(stem.clone()) {
                out.push(stem);
            }
        }
    }
    out
}

pub(super) fn name_bonus(name: &str, query: &str) -> f64 {
    let name = name.to_lowercase();
    let whole: String = query.split_whitespace().collect::<String>().to_lowercase();
    if name == whole {
        return 80.0;
    }
    let words: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| units(t) >= 2)
        .collect();
    if words.len() > 1 && words.contains(&name) {
        return 60.0;
    }
    if name.starts_with(&whole) {
        return (10.0 + 30.0 * (units(&whole) as f64 / units(&name) as f64)).round();
    }
    let split = regex!("([a-z])([A-Z])").replace_all(query, "$1 $2");
    let parts: Vec<String> = split
        .split(|c: char| c.is_whitespace() || matches!(c, '_' | '.' | '-'))
        .map(str::to_lowercase)
        .filter(|t| units(t) >= 2)
        .collect();
    if parts.len() > 1 && parts.iter().all(|t| name.contains(t.as_str())) {
        return 15.0;
    }
    if name.contains(&whole) {
        10.0
    } else {
        0.0
    }
}

pub(super) fn kind_bonus(kind: &str) -> f64 {
    match kind {
        "function" | "method" => 10.0,
        "interface" | "trait" | "route" | "protocol" => 9.0,
        "class" | "component" => 8.0,
        "struct" | "type_alias" => 6.0,
        "enum" => 5.0,
        "module" | "namespace" => 4.0,
        "field" | "property" | "constant" | "enum_member" => 3.0,
        "variable" => 2.0,
        "import" | "export" => 1.0,
        _ => 0.0,
    }
}

/// Bounded Levenshtein distance on UTF-16 units of lowercased names.
pub(super) fn distance(a: &[u16], b: &[u16], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut next = prev.clone();
    for (i, c) in a.iter().enumerate() {
        next[0] = i + 1;
        for (j, t) in b.iter().enumerate() {
            next[j + 1] = (prev[j] + usize::from(c != t)).min(1 + next[j].min(prev[j + 1]));
        }
        if next.iter().all(|d| *d > max) {
            return None;
        }
        std::mem::swap(&mut prev, &mut next);
    }
    Some(prev[b.len()]).filter(|d| *d <= max)
}

const KINDS: &str = "file module class struct interface trait protocol function method property
field variable constant enum enum_member type_alias namespace parameter import export route
component";
const LANGUAGES: &str = "typescript javascript tsx jsx arkts python go rust java c cpp csharp razor
php ruby swift kotlin dart svelte vue astro liquid pascal scala lua luau objc r solidity nix yaml
twig xml properties cfml cfscript cfquery cobol vbnet erlang lean sql terraform unknown";

/// Field filters in a query (`kind:`, `lang:`, `path:`, `name:`), OR'd per field.
#[derive(Default, Debug, PartialEq)]
pub(super) struct Parsed {
    pub text: String,
    pub kinds: BTreeSet<String>,
    pub languages: BTreeSet<String>,
    pub paths: Vec<String>,
    pub names: Vec<String>,
}

pub(super) fn parse(raw: &str) -> Parsed {
    let mut out = Parsed::default();
    let mut text = Vec::new();
    // A quoted span belongs to its token, whitespace included.
    for m in regex!(r#"(?s)(?:"[^"]*"|"[^"]*$|[^\s"])+"#).find_iter(raw) {
        let tok = m.as_str();
        let (key, value) = tok.split_once(':').unwrap_or(("", ""));
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        let known = |list: &str, v: &str| list.split_whitespace().any(|k| k == v);
        match key.to_lowercase().as_str() {
            _ if value.is_empty() => text.push(tok),
            "kind" if known(KINDS, value) => {
                out.kinds.insert(value.into());
            }
            "lang" | "language" if known(LANGUAGES, &value.to_lowercase()) => {
                out.languages.insert(value.to_lowercase());
            }
            "path" => out.paths.push(value.to_lowercase()),
            "name" => out.names.push(value.to_lowercase()),
            _ => text.push(tok),
        }
    }
    out.text = text.join(" ").trim().into();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reference_scoring() {
        assert_eq!(name_bonus("getUser", "getuser"), 80.0);
        assert_eq!(name_bonus("build", "CacheBuilder build"), 60.0);
        assert_eq!(name_bonus("PodGCControllerOptions", "Pod"), 14.0);
        assert_eq!(name_bonus("cache_user_get", "getUser"), 15.0);
        assert_eq!(name_bonus("forgetful", "get"), 10.0);
        let none = HashSet::new();
        let path_bonus = |path: &str, query: &str, projects: &HashSet<String>| {
            Paths::new(query, projects).score(path)
        };
        assert_eq!(path_bonus("src/auth/session.ts", "session", &none), 13.0);
        assert_eq!(
            path_bonus("src/auth/session.ts", "authSession", &none),
            15.0
        );
        assert_eq!(path_bonus("test/session.ts", "session", &none), -2.0);
        let project = HashSet::from(["freecg".to_owned()]);
        assert_eq!(path_bonus("freecg/a.ts", "freecg run", &project), 0.0);
        assert_eq!(path_bonus("freecg/a.ts", "freecg", &project), 5.0);
        assert_eq!(
            search_terms("getUserName foo_bar the"),
            [
                "getusername",
                "foo_bar",
                "get",
                "user",
                "name",
                "foo",
                "bar"
            ]
        );
        assert!(is_test_file("src/FooTest.kt") && !is_test_file("src/latest.kt"));
    }

    #[test]
    fn stems_like_the_reference() {
        assert_eq!(stems("running"), ["runn", "runne", "run"]);
        assert_eq!(stems("eviction"), ["evict"]);
        assert_eq!(stems("entries"), ["entry"]);
        assert_eq!(stems("carried"), ["carrie", "carri", "carry"]);
        assert_eq!(stems("getter"), ["gett", "gette", "get"]);
        assert!(stems("class").is_empty());
        assert_eq!(
            stemmed_terms("caching indexes"),
            ["caching", "indexes", "cach", "cache", "index"]
        );
    }

    #[test]
    fn parses_field_filters() {
        let p = parse(r#"kind:function lang:Go path:"my dir/x" name:Auth TODO: foo:bar kind:nope"#);
        assert_eq!(p.text, "TODO: foo:bar kind:nope");
        assert_eq!(p.paths, ["my dir/x"]);
        assert_eq!(p.names, ["auth"]);
        assert!(p.kinds.contains("function") && p.languages.contains("go"));
        assert_eq!(parse("  ").text, "");
    }
}
