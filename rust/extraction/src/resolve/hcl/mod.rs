// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Which declaration a name in an HCL file means.
//!
//! Terragrunt sees the names of one file, and those of other files only through an include, a
//! dependency or `read_terragrunt_config`. Packer sees all files of a folder. A test of
//! Terraform sees the module that it tests.

use super::Hit;
use crate::files::{FastMap, Files};
use crate::sheet::{folder, join};
use crate::value::Value;

pub(super) struct Index<'a> {
    files: &'a Files,
    /// Declarations of HCL by file and qualified name.
    own: FastMap<(&'a str, &'a str), Vec<&'a Value>>,
    /// Those of Packer and of Terraform by folder, language and qualified name.
    shared: FastMap<(&'a str, bool, &'a str), Vec<&'a Value>>,
    /// The file that stands for a Terraform module.
    entries: FastMap<&'a str, &'a Value>,
}

fn one<'a>(found: Option<&Vec<&'a Value>>) -> Option<&'a Value> {
    match found?[..] {
        [one] => Some(one),
        _ => None,
    }
}

fn packer(path: &str) -> bool {
    path.ends_with(".pkr.hcl") || path.ends_with(".pkrvars.hcl")
}

impl<'a> Index<'a> {
    pub fn new(files: &'a Files) -> Self {
        let mut index = Self {
            files,
            own: FastMap::default(),
            shared: FastMap::default(),
            entries: FastMap::default(),
        };
        if !files.keys().any(|path| path.ends_with(".hcl")) {
            return index;
        }
        for (path, file) in files.iter() {
            let terraform = path.ends_with(".tf") || path.ends_with(".tofu");
            if !terraform && !file["hcl"].is_object() {
                continue;
            }
            for node in super::nodes(file) {
                let Some(name) = node["qualifiedName"].as_str() else {
                    continue;
                };
                if node["kind"] == "file" {
                    if terraform && (path.ends_with("/main.tf") || path == "main.tf") {
                        index.entries.insert(folder(path), node);
                    } else if terraform {
                        index.entries.entry(folder(path)).or_insert(node);
                    }
                    continue;
                }
                if !terraform {
                    index.own.entry((path, name)).or_default().push(node);
                }
                if terraform || packer(path) {
                    let key = (folder(path), terraform, name);
                    index.shared.entry(key).or_default().push(node);
                }
            }
        }
        index
    }

    fn file(&self, path: &str) -> Option<&'a Value> {
        let mut nodes = super::nodes(self.files.get(path)?);
        nodes.find(|n| n["kind"] == "file")
    }

    /// The path of the project that a fact gives.
    fn path(&self, from: &str, fact: &Value) -> Option<String> {
        let rest = fact["rest"].as_str()?;
        // A Terraform source has `//` between the package and the module.
        let rest = rest.split('?').next()?;
        let mut base = match fact["from"].as_str()? {
            "own" => folder(from).to_owned(),
            "root" => String::new(),
            _ => {
                let name = fact["up"].as_str()?;
                let mut at = folder(from);
                loop {
                    if at.is_empty() {
                        return None;
                    }
                    at = folder(at);
                    let found = join(at, name)?;
                    if self.files.get(&found).is_some() {
                        break found;
                    }
                }
            }
        };
        for _ in 0..fact["dirs"].as_u64()? {
            base = folder(&base).to_owned();
        }
        join(&base, rest)
    }

    /// The configuration in a folder that a dependency names.
    fn config(&self, from: &str, fact: &Value) -> Option<String> {
        let folder = self.path(from, fact)?;
        if self.file(&folder).is_some() {
            return Some(folder);
        }
        let names = ["terragrunt.hcl", "terragrunt.stack.hcl"];
        let mut found = names.iter().filter_map(|name| join(&folder, name));
        found.find(|path| self.file(path).is_some())
    }

    /// The folder of the Terraform module that a configuration runs.
    fn module(&self, path: &str) -> Option<String> {
        let facts = &self.files.get(path)?["hcl"];
        if facts["source"].is_object() {
            return self.path(path, &facts["source"]);
        }
        if self.entries.contains_key(folder(path)) {
            return Some(folder(path).to_owned());
        }
        let mut found = None;
        for (_, include) in facts["includes"].as_object().into_iter().flatten() {
            let file = self.path(path, include)?;
            let source = &self.files.get(&file)?["hcl"]["source"];
            // A plain relative path is one of the file that includes it.
            let from = if source["from"] == "own" { path } else { &file };
            if source.is_object() && found.replace(self.path(from, source)?).is_some() {
                return None;
            }
        }
        found
    }

    fn terraform(&self, folder: &str, name: &str) -> Option<&'a Value> {
        one(self.shared.get(&(folder, true, name)))
    }

    pub fn resolve(&self, path: &str, site: &Value) -> Option<Hit<'a>> {
        let name = site["referenceName"].as_str()?;
        let facts = &self.files.get(path)?["hcl"];
        let via = site["via"].as_str().unwrap_or_default();
        let node = match site["want"].as_str()? {
            "file" => self.file(&self.path(path, &site["path"])?)?,
            "config" => self.file(&self.config(path, &site["path"])?)?,
            "module" => self.entries.get(&*self.path(path, &site["path"])?)?,
            "read" => {
                let from = self.path(path, &facts["reads"][via])?;
                one(self.own.get(&(&*from, name)))?
            }
            "included" => {
                let from = self.path(path, &facts["includes"][via])?;
                one(self.own.get(&(&*from, name)))?
            }
            "output" => {
                let config = self.config(path, &facts["folders"][via])?;
                self.terraform(&self.module(&config)?, name)?
            }
            "input" => self.terraform(&self.module(path)?, name)?,
            _ => return Some(Hit::qualified(self.name(path, name)?)),
        };
        Some(Hit::qualified(node))
    }

    fn name(&self, path: &str, name: &str) -> Option<&'a Value> {
        if let Some(found) = self.own.get(&(path, name)) {
            return one(Some(found));
        }
        let folder = folder(path);
        if packer(path) {
            return one(self.shared.get(&(folder, false, name)));
        }
        if path.ends_with(".tftest.hcl") {
            // Tests lie beside the module or in a folder of it.
            let above = folder
                .strip_suffix("tests")
                .map(|f| f.trim_end_matches('/'));
            let own = self.terraform(folder, name);
            return own.or_else(|| self.terraform(above?, name));
        }
        None
    }
}

#[cfg(test)]
mod tests;
