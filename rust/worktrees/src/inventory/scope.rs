//! The reference's default index scope (src/extraction/index.ts,
//! `buildDefaultIgnore`): built-in patterns, then the root `.gitignore`.
//! These apply to tracked files too. Committing a dependency directory does
//! not make it project code. A negation such as `!vendor/` opts back in.

use freecg_contracts::{Error, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

pub(super) const MAX_FILE_SIZE: u64 = 1024 * 1024;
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

pub(super) struct Scope(Gitignore);

impl Scope {
    pub(super) fn new(gitignore: &[u8]) -> Result<Self> {
        let mut rules = GitignoreBuilder::new("");
        rules
            .case_insensitive(true)
            .map_err(|_| Error::Unsupported)?;
        for name in DIRECTORIES.split_whitespace() {
            rules
                .add_line(None, &format!("{name}/"))
                .map_err(|_| Error::Unsupported)?;
        }
        for name in ANDROID.split_whitespace() {
            rules
                .add_line(None, &format!("**/res/{name}*/"))
                .map_err(|_| Error::Unsupported)?;
        }
        // Encrypted or binary files are not patterns, and one bad line does
        // not discard the others.
        if !gitignore.contains(&0) {
            for line in std::str::from_utf8(gitignore).unwrap_or_default().lines() {
                let _ = rules.add_line(None, line);
            }
        }
        Ok(Self(rules.build().map_err(|_| Error::Unsupported)?))
    }

    /// An excluded parent directory wins over any negation below it.
    pub(super) fn excludes(&self, path: &str) -> bool {
        path.len() > MAX_PATH_BYTES
            || path
                .match_indices('/')
                .any(|(end, _)| self.0.matched(&path[..end], true).is_ignore())
            || self.0.matched(path, false).is_ignore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_reference_defaults_and_root_negations() {
        let scope = Scope::new(b"").unwrap();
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
        assert!(scope.excludes(&"x/".repeat(600)));
        let scope = Scope::new(b"!vendor/\r\n[\n/local/\n*.gen.ts\n").unwrap();
        assert!(!scope.excludes("vendor/a.go"));
        assert!(scope.excludes("vendor/node_modules/a.js"));
        assert!(scope.excludes("local/a.ts"));
        assert!(!scope.excludes("sub/local/a.ts"));
        assert!(scope.excludes("src/a.gen.ts"));
        // Not text, so there is no opt-in.
        assert!(Scope::new(b"!vendor/\n\0").unwrap().excludes("vendor/a.go"));
    }
}
