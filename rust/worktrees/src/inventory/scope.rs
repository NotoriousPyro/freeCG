// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The reference's default index scope (src/extraction/index.ts,
//! `buildDefaultIgnore`): built-in patterns, then the root `.gitignore`.
//! These apply to tracked files too. Committing a dependency directory does
//! not make it project code. A negation such as `!vendor/` opts back in.

use super::Project;
use freecg_contracts::{Error, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// Generated bindings and single-file libraries pass 1 MiB, parser tables pass 2 MiB.
pub(super) const MAX_FILE_SIZE: u64 = 2 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 1024;

const DIRECTORIES: &str = "node_modules bower_components jspm_packages web_modules .yarn
.pnpm-store .next .nuxt .svelte-kit .turbo .vite .parcel-cache .angular .docusaurus
storybook-static .vinxi .nitro out-tsc .vercel .netlify .wrangler dist build out .output
coverage .nyc_output __pycache__ __pypackages__ .venv venv .pixi .pdm-build .mypy_cache
.pytest_cache .ruff_cache .tox .nox .hypothesis .ipynb_checkpoints .eggs target .gradle obj
vendor .build Pods Carthage DerivedData .swiftpm .dart_tool .pub-cache .cxx
.externalNativeBuild vcpkg_installed .bloop .metals lua_modules .luarocks __history
__recovery .cache *.egg-info cmake-build-* bazel-*";

const ANDROID: &str =
    "anim animator color drawable font layout menu mipmap navigation transition values xml";

pub(super) struct Scope {
    defaults: Gitignore,
    all: Gitignore,
    include: Gitignore,
    exclude: Gitignore,
}

fn matcher<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Gitignore> {
    let mut rules = GitignoreBuilder::new("");
    rules
        .case_insensitive(true)
        .map_err(|_| Error::Unsupported)?;
    // One bad line does not discard the others.
    for line in lines {
        let _ = rules.add_line(None, line);
    }
    rules.build().map_err(|_| Error::Unsupported)
}

/// An excluded parent directory wins over any negation below it.
fn matches(rules: &Gitignore, path: &str) -> bool {
    path.match_indices('/')
        .any(|(end, _)| rules.matched(&path[..end], true).is_ignore())
        || rules.matched(path, false).is_ignore()
}

/// The folder in a path that no index looks into, unless the root `.gitignore` opts it in.
pub fn left_out(path: &str) -> Option<&str> {
    let mut folders = path.split('/').rev().skip(1);
    folders.find(|folder| {
        DIRECTORIES
            .split_whitespace()
            .any(|name| name.eq_ignore_ascii_case(folder))
    })
}

/// Files that a project wants to see last, such as an old implementation.
pub struct Aside(Gitignore);

impl Default for Aside {
    fn default() -> Self {
        Self(Gitignore::empty())
    }
}

impl Aside {
    pub(super) fn new(patterns: &[String]) -> Result<Self> {
        matcher(patterns.iter().map(String::as_str)).map(Self)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn holds(&self, path: &str) -> bool {
        !self.is_empty() && matches(&self.0, path)
    }

    /// Whether a query names a path in here, so that it is meant.
    pub fn named_in<'f>(&self, query: &str, files: impl Iterator<Item = &'f str> + Clone) -> bool {
        if self.is_empty() {
            return false;
        }
        let words = query.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;?!".contains(c));
        words.map(|w| w.trim_end_matches(['.', ':'])).any(|word| {
            let path = word.replace('\\', "/");
            let path = path.trim_start_matches("./");
            if path.contains('/') {
                let folder = path.trim_end_matches('/');
                return self.holds(path) || self.0.matched(folder, true).is_ignore();
            }
            // A file name without its folder counts if only this code has it.
            let tail = format!("/{path}");
            let mut found = (files.clone())
                .filter(|f| path.contains('.') && (*f == path || f.ends_with(&tail)))
                .peekable();
            found.peek().is_some() && found.all(|f| self.holds(f))
        })
    }
}

impl Scope {
    pub(super) fn new(gitignore: &[u8], project: &Project) -> Result<Self> {
        let mut defaults: Vec<_> = DIRECTORIES
            .split_whitespace()
            .map(|name| format!("{name}/"))
            .collect();
        defaults.extend(
            ANDROID
                .split_whitespace()
                .map(|name| format!("**/res/{name}*/")),
        );
        let defaults = || defaults.iter().map(String::as_str);
        // Encrypted or binary files are not patterns.
        let own = if gitignore.contains(&0) {
            ""
        } else {
            std::str::from_utf8(gitignore).unwrap_or_default()
        };
        Ok(Self {
            defaults: matcher(defaults())?,
            all: matcher(defaults().chain(own.lines()))?,
            include: matcher(project.include.iter().map(String::as_str))?,
            exclude: matcher(project.exclude.iter().map(String::as_str))?,
        })
    }

    pub(super) fn excludes(&self, path: &str) -> bool {
        path.len() > MAX_PATH_BYTES
            || matches(&self.exclude, path)
            || if self.includes(path) {
                matches(&self.defaults, path)
            } else {
                matches(&self.all, path)
            }
    }

    /// Whether the project wants this file even if Git ignores it.
    pub(super) fn includes(&self, path: &str) -> bool {
        !self.include.is_empty() && matches(&self.include, path)
    }

    /// Whether a directory can hold no wanted file.
    pub(super) fn prunes(&self, directory: &str) -> bool {
        [&self.defaults, &self.exclude]
            .iter()
            .any(|rules| rules.matched(directory, true).is_ignore())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_reference_defaults_and_root_negations() {
        let scope = Scope::new(b"", &Project::default()).unwrap();
        for path in [
            "vendor/a.go",
            "deep/Target/debug/a.rs",
            "pkg.egg-info/a.py",
            "cmake-build-debug/a.c",
            "app/res/values-es/strings.xml",
            "sub/dist/a.js",
        ] {
            assert!(scope.excludes(path), "{path}");
        }
        for path in [
            "src/vendor.go",
            "build.rs",
            "app/res/raw/a.js",
            "resources/values/a.xml",
            "targets/a.rs",
        ] {
            assert!(!scope.excludes(path), "{path}");
        }
        assert_eq!(left_out("src/Build/a.rs"), Some("Build"));
        assert_eq!(left_out("src/build.rs"), None);
        assert!(scope.excludes(&"x/".repeat(600)));
        let scope = Scope::new(b"!vendor/\r\n[\n/local/\n*.gen.ts\n", &Project::default()).unwrap();
        assert!(!scope.excludes("vendor/a.go"));
        assert!(scope.excludes("vendor/node_modules/a.js"));
        assert!(scope.excludes("local/a.ts"));
        assert!(!scope.excludes("sub/local/a.ts"));
        assert!(scope.excludes("src/a.gen.ts"));
        // Not text, so there is no opt-in.
        assert!(Scope::new(b"!vendor/\n\0", &Project::default())
            .unwrap()
            .excludes("vendor/a.go"));
    }

    #[test]
    fn project_patterns_take_precedence_over_git() {
        let project = Project::parse(&serde_json::json!({
            "include": ["Tools/", "node_modules/"],
            "exclude": ["static/", "Tools/old/"]
        }));
        let scope = Scope::new(b"/Tools/\n", &project).unwrap();
        assert!(!scope.excludes("Tools/a.ts") && scope.includes("Tools/a.ts"));
        assert!(scope.excludes("Tools/old/a.ts") && scope.excludes("web/static/a.js"));
        assert!(scope.excludes("node_modules/a.js"));
        assert!(!scope.excludes("src/a.ts"));
    }
}
