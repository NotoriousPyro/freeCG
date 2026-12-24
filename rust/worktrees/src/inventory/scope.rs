// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The reference's default index scope (SpannerCG's src/extraction/index.ts,
//! `buildDefaultIgnore`): built-in patterns, then the root `.gitignore`.
//! Unlike there, words such as `build` count only in lower case and not below `src`.
//! These apply to tracked files too. Committing a dependency directory does
//! not make it project code. A negation such as `!vendor/` opts back in.

use super::Project;
use freecg_contracts::{Error, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::sync::OnceLock;

/// Generated bindings and single-file libraries pass 1 MiB, parser tables pass 2 MiB.
pub(super) const MAX_FILE_SIZE: u64 = 2 * 1024 * 1024;
const MAX_PATH_BYTES: usize = 1024;

const DIRECTORIES: &str = "node_modules bower_components jspm_packages web_modules .yarn
.pnpm-store .next .nuxt .svelte-kit .turbo .vite .parcel-cache .angular .docusaurus
storybook-static .vinxi .nitro out-tsc .vercel .netlify .wrangler .output .nyc_output __pycache__ __pypackages__ .venv venv .pixi .pdm-build .mypy_cache
.pytest_cache .ruff_cache .tox .nox .hypothesis .ipynb_checkpoints .eggs .gradle .build Pods Carthage DerivedData .swiftpm .dart_tool .pub-cache .cxx
.externalNativeBuild vcpkg_installed .bloop .metals lua_modules .luarocks __history
__recovery .cache *.egg-info cmake-build-* bazel-*";

/// Ordinary words as well. Tools write them in lower case, so `lib/Dist` is source.
const WORDS: &str = "dist build out target obj vendor coverage";

/// Of those, the ones that are source somewhere below `src`, as in `src/resolve/build`.
/// The output of a build is next to its project, and Git ignores it.
const SOURCE: &str = "build out target";

const ANDROID: &str =
    "anim animator color drawable font layout menu mipmap navigation transition values xml";

pub(super) struct Scope {
    defaults: Gitignore,
    all: Gitignore,
    include: Gitignore,
    exclude: Gitignore,
}

fn matcher<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Gitignore> {
    build(GitignoreBuilder::new(""), lines)
}

fn build<'a>(
    mut rules: GitignoreBuilder,
    lines: impl Iterator<Item = &'a str>,
) -> Result<Gitignore> {
    rules
        .case_insensitive(true)
        .map_err(|_| Error::Unsupported)?;
    // One bad line does not discard the others.
    for line in lines {
        let _ = rules.add_line(None, line);
    }
    rules.build().map_err(|_| Error::Unsupported)
}

/// The folders that no index looks into, before the rules of a project.
fn defaults() -> GitignoreBuilder {
    let mut rules = GitignoreBuilder::new("");
    let mut add = |line: String| {
        let _ = rules.add_line(None, &line);
    };
    WORDS
        .split_whitespace()
        .for_each(|name| add(format!("{name}/")));
    SOURCE
        .split_whitespace()
        .for_each(|name| add(format!("!**/src/**/{name}/")));
    rules
}

/// An excluded parent directory wins over any negation below it.
fn matches(rules: &Gitignore, path: &str) -> bool {
    path.match_indices('/')
        .any(|(end, _)| rules.matched(&path[..end], true).is_ignore())
        || rules.matched(path, false).is_ignore()
}

/// The folder in a path that no index looks into, unless the root `.gitignore` opts it in.
pub fn left_out(path: &str) -> Option<&str> {
    static SCOPE: OnceLock<Option<Scope>> = OnceLock::new();
    let scope = SCOPE
        .get_or_init(|| Scope::new(b"", &Project::default()).ok())
        .as_ref()?;
    let (end, _) = path
        .match_indices('/')
        .find(|(end, _)| scope.prunes(&path[..*end]))?;
    path[..end].rsplit('/').next()
}

/// Files that a project wants to see last, such as an old implementation.
pub struct Aside(Gitignore);

impl Default for Aside {
    fn default() -> Self {
        Self(Gitignore::empty())
    }
}

impl Aside {
    pub(super) fn new<'a>(patterns: impl Iterator<Item = &'a String>) -> Result<Self> {
        matcher(patterns.map(String::as_str)).map(Self)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn holds(&self, path: &str) -> bool {
        if self.is_empty() {
            return false;
        }
        // The nearest match decides, so that a part of a folder can stay in place.
        let folders = path
            .rmatch_indices('/')
            .map(|(end, _)| (&path[..end], true));
        std::iter::once((path, false))
            .chain(folders)
            .map(|(path, folder)| self.0.matched(path, folder))
            .find(|found| !found.is_none())
            .is_some_and(|found| found.is_ignore())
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
        let mut lines: Vec<_> = DIRECTORIES
            .split_whitespace()
            .map(|name| format!("{name}/"))
            .collect();
        lines.extend(
            ANDROID
                .split_whitespace()
                .map(|name| format!("**/res/{name}*/")),
        );
        let lines = || lines.iter().map(String::as_str);
        // Encrypted or binary files are not patterns.
        let own = if gitignore.contains(&0) {
            ""
        } else {
            std::str::from_utf8(gitignore).unwrap_or_default()
        };
        Ok(Self {
            defaults: build(defaults(), lines())?,
            all: build(defaults(), lines().chain(own.lines()))?,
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
            "deep/target/debug/a.rs",
            "Node_Modules/a.js",
            "src/app/obj/a.cs",
            "src/dist/a.js",
            "src/build/node_modules/a.js",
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
            "lib/Dist/Zilla.pm",
            "tools/Build/a.cs",
            "src/build/a.rs",
            "crates/a/src/resolve/target/mod.rs",
        ] {
            assert!(!scope.excludes(path), "{path}");
        }
        assert_eq!(left_out("web/build/a.rs"), Some("build"));
        assert_eq!(left_out("src/build.rs"), None);
        assert_eq!(left_out("src/build/a.rs"), None);
        assert!(scope.excludes(&"x/".repeat(600)));
        let scope = Scope::new(b"build/\n", &Project::default()).unwrap();
        assert!(scope.excludes("src/build/a.rs"));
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
