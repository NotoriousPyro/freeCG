// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which function, constant or file a name in a shell script means.
//!
//! All functions of a shell have one table. A name means the function of the same file, of a
//! file that this one sources, or of a file that is loaded together with it. After that it
//! means a function of the project if only one has the name and no common program has it.
//! Where two fit in one place there is no link.

use super::{list, loads::Loads, Hit};
use crate::files::{FastMap, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

/// Builtins and common programs. A function with such a name elsewhere in the project is
/// probably not meant.
const OUTSIDE: &str = " alias apt apt-get awk base64 basename bash bc bg bind break brew builtin \
    bunzip2 bzip2 caller cat cd chgrp chmod chown clang clear cmp column comm command compgen \
    complete compopt continue cp curl cut date dd declare df diff dig dirname dirs disown docker \
    du echo egrep enable env eval exec exit expand export expr false fc fg fgrep file find fold \
    fmt gcc getopts git go gpg grep groups gunzip gzip hash head help history hostname id \
    install jobs join jq kill killall kubectl less let ln local logger login logout ls lsof make \
    man mapfile md5sum mkdir mkfifo mktemp more mount mv nc nice nl node nohup npm npx od open \
    openssl paste patch perl pgrep ping pip pip3 pkill popd printf ps pushd pwd python python2 \
    python3 read readarray readlink readonly realpath reset return rev rm rmdir rsync ruby scp \
    screen sed seq service set sh sha1sum sha256sum shasum shift shopt shuf sleep sort source \
    split ssh stat stty su sudo suspend sync systemctl tail tar tee test time timeout times tmux \
    top touch tput tr trap true tty type typeset ulimit umask umount unalias uname uniq unset \
    unxz unzip uptime vi vim wait watch wc wget which who whoami xargs xz yarn yes zip zsh ";

struct Function<'a> {
    file: usize,
    node: &'a Value,
    /// The place in its file of the Bats test that declares it.
    test: Option<u64>,
    /// Declared in a function or a Bats file, so mostly a stand-in for the time of a test.
    inner: bool,
}

pub(super) struct Index<'a> {
    at: FastMap<&'a str, usize>,
    paths: Vec<(&'a str, &'a Value)>,
    functions: FastMap<&'a str, Vec<Function<'a>>>,
    constants: FastMap<&'a str, Vec<Function<'a>>>,
    /// Files by the last part of their path.
    names: FastMap<&'a str, Vec<usize>>,
    loads: Loads,
}

fn outside(name: &str) -> bool {
    OUTSIDE.split_ascii_whitespace().any(|o| o == name)
}

fn line(node: &Value) -> u64 {
    node["startLine"].as_u64().unwrap_or_default()
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            at: FastMap::default(),
            paths: Vec::new(),
            functions: FastMap::default(),
            constants: FastMap::default(),
            names: FastMap::default(),
            loads: Loads::default(),
        };
        let mut facts = Vec::new();
        for (path, file) in files.iter() {
            let own = &file["bash"];
            if !own.is_object() {
                continue;
            }
            let at = index.paths.len();
            index.at.insert(path, at);
            index.paths.push((path, &file["nodes"][0]));
            let name = path.rsplit('/').next().unwrap_or(path);
            index.names.entry(name).or_default().push(at);
            facts.push(own);
            let tables = [
                ("functions", &mut index.functions),
                ("constants", &mut index.constants),
            ];
            for (key, table) in tables {
                for row in list(&own[key]) {
                    if let (Some(name), Some(node)) = (row[0].as_str(), row[1].as_u64()) {
                        let node = &file["nodes"][node as usize];
                        let test = row[2].as_u64();
                        table.entry(name).or_default().push(Function {
                            file: at,
                            node,
                            test,
                            inner: row[3] == true || path.ends_with(".bats"),
                        });
                    }
                }
            }
        }
        index.loads = Loads::new(index.paths.len());
        for (at, own) in facts.iter().enumerate() {
            for load in list(&own["loads"]) {
                let (Some(path), Some(how)) = (load[0].as_str(), load[1].as_str()) else {
                    continue;
                };
                if let Some(found) = index.file(index.paths[at].0, path, how) {
                    index.loads.add(at, found);
                }
            }
        }
        index
    }

    fn file(&self, from: &str, path: &str, how: &str) -> Option<usize> {
        let whole = |base: &str| {
            let path = join(base, path)?;
            let ends = ["", ".bash", ".sh"];
            ends.iter()
                .find_map(|end| self.at.get(&*format!("{path}{end}")).copied())
        };
        match how {
            "own" => whole(folder(from)),
            "root" => whole(""),
            "plain" => {
                let (near, root) = (whole(folder(from)), whole(""));
                match (near, root) {
                    (Some(a), Some(b)) if a != b => None,
                    _ => near.or(root),
                }
            }
            _ => {
                let end = join("", path)?;
                let name = end.rsplit('/').next()?;
                let fits = |at: &&usize| {
                    let whole = self.paths[**at].0;
                    whole
                        .strip_suffix(&*end)
                        .is_some_and(|f| f.is_empty() || f.ends_with('/'))
                };
                super::unique(self.names.get(name)?.iter().filter(fits)).copied()
            }
        }
    }

    fn nearest(
        &self,
        from: usize,
        name: &str,
        all: &[Function<'a>],
        site: &Value,
    ) -> Option<&'a Value> {
        let test = site["test"].as_u64();
        let at = site["line"].as_u64().unwrap_or_default();
        // Two versions in one file are mostly the two branches of a condition.
        let one = |fit: Vec<&Function<'a>>, own: bool| match fit[..] {
            [] => None,
            [one] => Some(Some(one.node)),
            _ if own => {
                let before = fit.iter().filter(|f| line(f.node) <= at);
                let last = before.map(|f| f.node).max_by_key(|n| line(n));
                Some(last.filter(|_| test.is_some()))
            }
            _ => Some(None),
        };
        let own = || all.iter().filter(|f| f.file == from);
        let inner = own()
            .filter(|f| f.test.is_some() && f.test == test)
            .collect();
        if let Some(found) = one(inner, true) {
            return found;
        }
        if let Some(found) = one(own().filter(|f| f.test.is_none()).collect(), true) {
            return found;
        }
        let shared: Vec<_> = all.iter().filter(|f| f.test.is_none()).collect();
        let loaded = self.loads.loaded(from);
        let fit = shared.iter().filter(|f| loaded.contains(&f.file));
        if let Some(found) = one(fit.copied().collect(), false) {
            return found;
        }
        let shared: Vec<_> = shared.into_iter().filter(|f| !f.inner).collect();
        let around = self.loads.around(from);
        let fit = shared.iter().filter(|f| around.contains(&f.file));
        if let Some(found) = one(fit.copied().collect(), false) {
            return found;
        }
        // A script of the project with that name can be meant as well.
        if outside(name) || self.names.contains_key(name) {
            return None;
        }
        // Only a file with an extension is a library if no file is seen to source it.
        let library = |f: &&Function| {
            let path = self.paths[f.file].0;
            path.rsplit('/').next().is_some_and(|n| n.contains('.')) || self.loads.sourced(f.file)
        };
        one(shared.into_iter().filter(library).collect(), false)?
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let from = *self.at.get(path)?;
        let name = site["referenceName"].as_str()?;
        let node = match site["want"].as_str()? {
            "function" => self.nearest(from, name, self.functions.get(name)?, site)?,
            "constant" => self.nearest(from, name, self.constants.get(name)?, site)?,
            _ => {
                let found = self.file(path, site["path"].as_str()?, site["from"].as_str()?)?;
                self.paths.get(found).filter(|_| found != from)?.1
            }
        };
        Some(Hit::qualified(node))
    }
}

#[cfg(test)]
mod tests;
