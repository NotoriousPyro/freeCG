// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Where Maven, Gradle, Ivy and Coursier keep what they have downloaded.

use super::named::Library;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// The caches of this user. Only those that exist.
#[derive(Clone, Debug, Default)]
pub struct Caches {
    maven: Vec<PathBuf>,
    gradle: Vec<PathBuf>,
    ivy: Vec<PathBuf>,
    /// Directories of Coursier that are laid out as Maven repositories.
    coursier: Vec<PathBuf>,
}

fn below(path: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(path).into_iter().flatten().flatten();
    let mut all: Vec<_> = entries.map(|e| e.path()).filter(|p| p.is_dir()).collect();
    all.sort();
    all
}

impl Caches {
    pub fn of_user() -> Self {
        let var = |name| {
            env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = var("USERPROFILE").or_else(|| var("HOME"));
        let at = |path: &str| home.as_ref().map(|home| home.join(path));
        let coursier = var("COURSIER_CACHE").or_else(|| {
            if cfg!(windows) {
                Some(var("LOCALAPPDATA")?.join("Coursier/Cache/v1"))
            } else if cfg!(target_os = "macos") {
                at("Library/Caches/Coursier/v1")
            } else {
                let base = var("XDG_CACHE_HOME").or_else(|| at(".cache"));
                Some(base?.join("coursier/v1"))
            }
        });
        Self::new(
            at(".m2/repository"),
            var("GRADLE_USER_HOME").or_else(|| at(".gradle")),
            at(".ivy2"),
            coursier,
        )
    }

    pub fn new(
        maven: Option<PathBuf>,
        gradle: Option<PathBuf>,
        ivy: Option<PathBuf>,
        coursier: Option<PathBuf>,
    ) -> Self {
        let one = |path: Option<PathBuf>, below: &str| {
            let path = path.map(|p| p.join(below)).filter(|p| p.is_dir());
            Vec::from_iter(path)
        };
        // `https/repo1.maven.org/maven2`: a repository starts at most two levels below its host.
        let hosts = coursier.iter().flat_map(|c| below(&c.join("https")));
        let mut repositories = Vec::new();
        for host in hosts.take(32) {
            let inner = below(&host);
            repositories.push(host);
            for path in inner.into_iter().take(32) {
                repositories.push(path);
            }
        }
        Self {
            maven: one(maven, ""),
            gradle: one(gradle, "caches/modules-2/files-2.1"),
            ivy: one(ivy, "cache"),
            coursier: repositories,
        }
    }

    pub fn is_empty(&self) -> bool {
        [&self.maven, &self.gradle, &self.ivy, &self.coursier]
            .iter()
            .all(|all| all.is_empty())
    }

    /// The jars of a library. One for several platforms has that of the JVM apart.
    pub fn find(&self, library: &Library) -> Vec<PathBuf> {
        let Library {
            group,
            name,
            version,
        } = library;
        let mut found = Vec::new();
        for name in [name.clone(), format!("{name}-jvm")] {
            let file = format!("{name}-{version}.jar");
            let folder = format!("{}/{name}/{version}", group.replace('.', "/"));
            let plain = self.maven.iter().chain(&self.coursier);
            let plain = plain.map(|root| root.join(&folder).join(&file));
            let gradle = self.gradle.iter().flat_map(|root| {
                let hashes = below(&root.join(group).join(&name).join(version));
                hashes.into_iter().map(|hash| hash.join(&file))
            });
            let ivy = self.ivy.iter().flat_map(|root| {
                let own = root.join(group).join(&name);
                ["jars", "bundles"].map(|sort| own.join(sort).join(&file))
            });
            // The caches hold the same file.
            found.extend(plain.chain(gradle).chain(ivy).find(|path| path.is_file()));
        }
        found
    }
}
