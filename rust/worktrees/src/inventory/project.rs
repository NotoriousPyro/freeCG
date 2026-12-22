// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The project's own index settings: `freecg.json` in the checkout root, or
//! the reference's `spannercg.json` when that is absent. As in the reference,
//! a bad file or entry is reported and skipped. It never stops indexing.
use super::{language, Background};
use serde_json::{json, Map, Value};
use std::{collections::BTreeMap, fs, path::Path};

pub const FILES: [&str; 2] = ["freecg.json", "spannercg.json"];
const MAX_SIZE: u64 = 1024 * 1024;

const LANGUAGES: [&str; 41] = [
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
    background: Vec<String>,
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

impl Project {
    pub fn load(root: &Path) -> Self {
        for name in FILES {
            let path = root.join(name);
            // A link could lead outside the checkout.
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_SIZE => {}
                Ok(_) => {
                    return Self {
                        warnings: vec![format!("{name}: not a regular file of at most 1 MB")],
                        ..Self::default()
                    }
                }
                Err(_) => continue,
            }
            let mut project = match fs::read(&path).map(|raw| serde_json::from_slice(&raw)) {
                Ok(Ok(value)) => Self::parse(&value),
                _ => Self {
                    warnings: vec!["not valid JSON".into()],
                    ..Self::default()
                },
            };
            for warning in &mut project.warnings {
                *warning = format!("{name}: {warning}");
            }
            project.source = Some(name);
            return project;
        }
        Self::default()
    }

    /// The settings committed at the identity's commit.
    pub fn committed(git: &crate::GitIdentity) -> freecg_contracts::Result<Self> {
        for name in FILES {
            let Some(raw) = crate::refs::blob(git, name)? else {
                continue;
            };
            let value = serde_json::from_slice(&raw).ok();
            let mut project = match value.filter(|_| raw.len() as u64 <= MAX_SIZE) {
                Some(value) => Self::parse(&value),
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
        let background = patterns(value, "background", &mut warnings);
        if !patterns(value, "includeIgnored", &mut warnings).is_empty() {
            warnings.push(
                "includeIgnored: nested Git repositories are separate checkouts. Query them by path"
                    .into(),
            );
        }
        Self {
            source: None,
            extensions,
            exclude,
            include,
            background,
            warnings,
        }
    }

    /// Files that answers show last. They are indexed like all others.
    pub fn background(&self) -> freecg_contracts::Result<Background> {
        Background::new(&self.background)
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
            "background": ["old/", ""],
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
        let background = p.background().unwrap();
        assert!(background.holds("old/a/b.ts") && !background.holds("new/old.ts"));
        assert!(Project::default().settings().is_empty());
    }
}
