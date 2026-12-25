// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The project's own index settings: `freecg.json` in the checkout root, or
//! the reference's `spannercg.json` when that is absent. As in the reference,
//! a bad file or entry is reported and skipped. It never stops indexing.
use super::{language, Aside};
use serde_json::{json, Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub const FILES: [&str; 2] = ["freecg.json", "spannercg.json"];
/// One person's settings for a clone, used instead of the files above. Git
/// never commits what is in this directory, and all worktrees share it.
const PRIVATE: &str = ".git/info/freecg.json";
const MAX_SIZE: u64 = 1024 * 1024;
const KEYS: [&str; 6] = [
    "extensions",
    "exclude",
    "include",
    "aside",
    "includeIgnored",
    "log",
];

const LANGUAGES: [&str; 53] = [
    "typescript",
    "tsx",
    "javascript",
    "jsx",
    "luau",
    "python",
    "go",
    "rust",
    "java",
    "c",
    "cpp",
    "csharp",
    "kotlin",
    "swift",
    "dart",
    "scala",
    "php",
    "ruby",
    "r",
    "lua",
    "yaml",
    "json",
    "nix",
    "cfml",
    "cfscript",
    "cobol",
    "objc",
    "arkts",
    "vbnet",
    "solidity",
    "erlang",
    "elixir",
    "haskell",
    "hcl",
    "powershell",
    "bash",
    "elisp",
    "perl",
    "html",
    "css",
    "gradle",
    "lean",
    "sql",
    "terraform",
    "twig",
    "pascal",
    "xml",
    "astro",
    "vue",
    "svelte",
    "properties",
    "liquid",
    "razor",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    /// The file these settings came from.
    pub source: Option<&'static str>,
    extensions: BTreeMap<String, &'static str>,
    pub(super) exclude: Vec<String>,
    pub(super) include: Vec<String>,
    aside: Vec<String>,
    /// Files that `.gitattributes` marks as generated or as code of others.
    marked: Vec<String>,
    /// Whether to log what freeCG does with this project. Off by default.
    pub log: bool,
    pub warnings: Vec<String>,
}

fn patterns(value: &Value, key: &str, warnings: &mut Vec<String>) -> Vec<String> {
    match value.get(key) {
        None => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                let text = item.as_str().map(str::trim).filter(|s| !s.is_empty());
                if text.is_none() {
                    warnings.push(format!("{key}: every pattern must be a non-empty string"));
                }
                text.map(str::to_owned)
            })
            .collect(),
        Some(_) => {
            warnings.push(format!("{key}: must be an array of patterns"));
            Vec::new()
        }
    }
}

fn private(common_dir: &Path) -> PathBuf {
    common_dir.join("info").join(FILES[0])
}

/// Settings that have no effect here, such as a misspelled name.
fn unknown(value: &Value) -> Vec<String> {
    let Some(settings) = value.as_object() else {
        return vec!["must be an object with settings".into()];
    };
    let plain = |key: &str| key.to_lowercase().trim_end_matches('s').to_owned();
    (settings.keys())
        .filter(|key| !KEYS.contains(&key.as_str()) && !key.starts_with('$'))
        .map(|key| {
            if key == "checkouts" {
                return "checkouts: only works in a folder outside a Git checkout".into();
            }
            match KEYS.iter().find(|known| plain(known) == plain(key)) {
                Some(known) => format!("{key:?}: unknown setting. Did you mean {known:?}?"),
                None => format!("{key:?}: unknown setting"),
            }
        })
        .collect()
}

/// Patterns of the files that GitHub also hides from diffs and statistics.
fn marked(root: &Path) -> Vec<String> {
    let path = root.join(".gitattributes");
    // A link could lead outside the checkout.
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_SIZE => {}
        _ => return Vec::new(),
    }
    let text = fs::read_to_string(path).unwrap_or_default();
    text.lines().filter_map(mark).collect()
}

fn mark(line: &str) -> Option<String> {
    let line = line.trim();
    let (pattern, attributes) = match line.strip_prefix('"') {
        Some(quoted) => quoted.split_once('"')?,
        None => line.split_once(char::is_whitespace)?,
    };
    // Git ignores patterns of whole folders and negated ones here.
    if pattern.starts_with(['#', '!', '[']) || pattern.ends_with('/') {
        return None;
    }
    let on = attributes.split_whitespace().rev().find_map(|attribute| {
        let (name, value) = attribute.split_once('=').unwrap_or((attribute, "true"));
        let plain = name.trim_start_matches(['-', '!']);
        ["linguist-generated", "linguist-vendored"]
            .contains(&plain)
            .then_some(plain == name && value != "false")
    })?;
    Some(format!("{}{pattern}", if on { "" } else { "!" }))
}

impl Project {
    pub fn load(root: &Path) -> Self {
        let private = crate::common_dir(root).map(|dir| (PRIVATE, private(&dir)));
        let shared = FILES.map(|name| (name, root.join(name)));
        let mut project = Self::first(private.into_iter().chain(shared)).unwrap_or_default();
        project.marked = marked(root);
        project
    }

    fn first(places: impl Iterator<Item = (&'static str, PathBuf)>) -> Option<Self> {
        for (name, path) in places {
            // A link could lead outside the checkout.
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_SIZE => {}
                Ok(_) => {
                    return Some(Self {
                        warnings: vec![format!("{name}: not a regular file of at most 1 MB")],
                        ..Self::default()
                    })
                }
                Err(_) => continue,
            }
            let mut project = match fs::read(&path).map(|raw| serde_json::from_slice(&raw)) {
                Ok(Ok(value)) => Self::read(name, &value),
                _ => Self {
                    warnings: vec!["not valid JSON".into()],
                    ..Self::default()
                },
            };
            for warning in &mut project.warnings {
                *warning = format!("{name}: {warning}");
            }
            project.source = Some(name);
            return Some(project);
        }
        None
    }

    /// The settings committed at the identity's commit, or the private ones.
    pub fn committed(git: &crate::GitIdentity) -> freecg_contracts::Result<Self> {
        let place = (PRIVATE, private(&git.common_dir));
        if let Some(project) = Self::first(std::iter::once(place)) {
            return Ok(project);
        }
        for name in FILES {
            let Some(raw) = crate::refs::blob(git, name)? else {
                continue;
            };
            let value = serde_json::from_slice(&raw).ok();
            let mut project = match value.filter(|_| raw.len() as u64 <= MAX_SIZE) {
                Some(value) => Self::read(name, &value),
                None => Self {
                    warnings: vec!["not valid JSON of at most 1 MB".into()],
                    ..Self::default()
                },
            };
            for warning in &mut project.warnings {
                *warning = format!("{name}: {warning}");
            }
            project.source = Some(name);
            return Ok(project);
        }
        Ok(Self::default())
    }

    fn read(name: &str, value: &Value) -> Self {
        let mut project = Self::parse(value);
        // The reference's file has settings that do not concern freeCG.
        if name != FILES[1] {
            project.warnings.extend(unknown(value));
        }
        project
    }

    pub fn parse(value: &Value) -> Self {
        let mut warnings = Vec::new();
        let mut extensions = BTreeMap::new();
        for (key, target) in value["extensions"].as_object().into_iter().flatten() {
            let ext = key.trim().trim_start_matches('.').to_lowercase();
            let target = LANGUAGES.iter().find(|l| *target == **l);
            match target {
                Some(target) if !ext.is_empty() && !ext.contains(['.', '/', '\\']) => {
                    extensions.insert(ext, *target);
                }
                Some(_) => warnings.push(format!("extensions: {key:?} is not a file extension")),
                None => warnings.push(format!("extensions: {key:?} has no supported language")),
            }
        }
        let exclude = patterns(value, "exclude", &mut warnings);
        let include = patterns(value, "include", &mut warnings);
        let aside = patterns(value, "aside", &mut warnings);
        if !patterns(value, "includeIgnored", &mut warnings).is_empty() {
            warnings.push(
                "includeIgnored: nested Git repositories are separate checkouts. Query them by path"
                    .into(),
            );
        }
        let log = value.get("log").is_some_and(|log| {
            if !log.is_boolean() {
                warnings.push("log: must be true or false".into());
            }
            *log == true
        });
        Self {
            source: None,
            extensions,
            exclude,
            include,
            aside,
            marked: Vec::new(),
            log,
            warnings,
        }
    }

    /// Files that answers show last. They are indexed like all others.
    pub fn aside(&self) -> freecg_contracts::Result<Aside> {
        // The project's own patterns come last, so that they win.
        Aside::new(self.marked.iter().chain(&self.aside))
    }

    /// Settings that change which files are indexed or how. Empty by default.
    pub fn settings(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if !self.extensions.is_empty() {
            out.insert("extensions".into(), json!(self.extensions));
        }
        for (key, list) in [("exclude", &self.exclude), ("include", &self.include)] {
            if !list.is_empty() {
                out.insert(key.into(), json!(list));
            }
        }
        out
    }

    /// The language of a path. A mapped `.h` file is not inspected further.
    pub fn language(&self, path: &str) -> Option<&'static str> {
        let mapped = || {
            let ext = Path::new(path).extension()?.to_str()?.to_lowercase();
            self.extensions.get(&ext).copied()
        };
        if self.extensions.is_empty() || matches!(language(path), Some("liquid" | "erlang")) {
            return language(path);
        }
        mapped().or_else(|| language(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_valid_settings_and_reports_the_rest() {
        let p = Project::parse(&json!({
            "extensions": {".Dota_Lua": "lua", "tpl": "php", ".d.ts": "lua", ".q": "klingon", ".h": "cpp"},
            "exclude": ["static/", " ", 7],
            "include": "Tools/",
            "aside": ["old/", ""],
            "includeIgnored": ["services/"],
            "spanner": {}
        }));
        assert_eq!(p.language("a/x.dota_lua"), Some("lua"));
        assert_eq!(p.language("x.TPL"), Some("php"));
        assert_eq!(
            (p.language("x.h"), p.language("x.ts")),
            (Some("cpp"), Some("typescript"))
        );
        assert_eq!(p.language("x.q"), None);
        assert_eq!((p.exclude.len(), p.include.len()), (1, 0));
        assert_eq!(p.warnings.len(), 7, "{:?}", p.warnings);
        // Showing files last does not need a new index.
        assert_eq!(p.settings().len(), 2);
        let aside = p.aside().unwrap();
        assert!(aside.holds("old/a/b.ts") && !aside.holds("new/old.ts"));
        assert!(Project::default().settings().is_empty());
    }

    #[test]
    fn the_log_is_off_by_default_and_needs_no_new_index() {
        let log = |value: Value| {
            let p = Project::read("freecg.json", &value);
            assert!(p.settings().is_empty());
            (p.log, p.warnings.len())
        };
        assert_eq!(log(json!({})), (false, 0));
        assert_eq!(log(json!({"log": true})), (true, 0));
        assert_eq!(log(json!({"log": false})), (false, 0));
        assert_eq!(log(json!({"log": "yes"})), (false, 1));
    }

    #[test]
    fn git_attributes_set_files_aside() {
        let lines = [
            "# comment linguist-generated",
            "*.lock text",
            "dist/** linguist-generated",
            "\"my libs/**\" text linguist-vendored=true",
            "dist/ours/** -linguist-generated",
            "docs/api/*.js linguist-generated=false",
            "whole/ linguist-vendored",
        ];
        let mut project = Project::parse(&json!({"aside": ["!dist/kept.js"]}));
        project.marked = lines.iter().filter_map(|line| mark(line)).collect();
        let aside = project.aside().unwrap();
        for path in ["dist/a.js", "dist/b/c.js", "my libs/x.c"] {
            assert!(aside.holds(path), "{path}");
        }
        for path in [
            "dist/ours/a.js",
            "dist/kept.js",
            "docs/api/a.js",
            "whole/a.c",
            "a.lock",
        ] {
            assert!(!aside.holds(path), "{path}");
        }
        assert!(project.settings().is_empty());
    }

    #[test]
    fn reports_unknown_settings_of_its_own_file_only() {
        let value = json!({"$schema": "x", "exclude": [], "excludes": ["a/"], "Aside": [], "colour": 1, "checkouts": []});
        let own = Project::read("freecg.json", &value).warnings.join("\n");
        for part in [
            "\"excludes\": unknown setting. Did you mean \"exclude\"?",
            "\"Aside\": unknown setting. Did you mean \"aside\"?",
            "\"colour\": unknown setting",
            "checkouts: only works in a folder outside a Git checkout",
        ] {
            assert!(own.contains(part), "{part}: {own}");
        }
        assert_eq!(own.lines().count(), 4, "{own}");
        assert_eq!(Project::read("freecg.json", &json!([])).warnings.len(), 1);
        assert!(Project::read("spannercg.json", &value).warnings.is_empty());
    }
}
