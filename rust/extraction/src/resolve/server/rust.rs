// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Rust handlers, by module path from the file that registers them.
use super::{callable, nodes, unique, Context, Found};
use serde_json::Value;

impl<'a> Context<'a> {
    /// The file of module `directory` when it is not a crate root itself.
    fn rust_module(&self, directory: &str) -> Option<&'a str> {
        let paths = ["/mod.rs", ".rs", "/main.rs", "/lib.rs"];
        let found = paths.iter().find_map(|suffix| {
            let path = format!("{directory}{suffix}");
            self.files.get_key_value(path.trim_start_matches('/'))
        });
        found.map(|(path, _)| path.as_str())
    }

    pub(super) fn rust(&self, path: &str, hint: &Value) -> Found<'a> {
        if let Some(node) = self.node(path, &hint["handler"]) {
            return Some((node, None));
        }
        let (mut path, _) = self.files.get_key_value(path)?;
        let stem = path.strip_suffix(".rs")?;
        let (parent, name) = stem.rsplit_once('/').unwrap_or(("", stem));
        // Submodules live here.
        let mut directory = if matches!(name, "main" | "lib" | "mod") {
            parent.to_owned()
        } else {
            stem.to_owned()
        };
        let mut parts: Vec<_> = hint["expr"]
            .as_str()?
            .split("::")
            .filter(|p| !p.is_empty())
            .collect();
        let last = parts.pop()?;
        let mut inline: Vec<&str> = Vec::new();
        for part in parts {
            match part {
                "self" => continue,
                "crate" | "super" => {
                    while let Some((up, _)) = directory.rsplit_once('/') {
                        let root = part == "crate"
                            && ["main.rs", "lib.rs"]
                                .iter()
                                .any(|f| self.files.contains_key(&format!("{directory}/{f}")));
                        if root {
                            break;
                        }
                        directory = up.to_owned();
                        if part == "super" {
                            break;
                        }
                    }
                    path = self.files.get_key_value(self.rust_module(&directory)?)?.0;
                }
                name => {
                    let next = if directory.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{directory}/{name}")
                    };
                    let file = [format!("{next}.rs"), format!("{next}/mod.rs")];
                    match file.iter().find_map(|f| self.files.get_key_value(f)) {
                        Some((file, _)) if inline.is_empty() => {
                            path = file;
                            directory = next;
                        }
                        // An inline module or a type in the current file.
                        _ => inline.push(name),
                    }
                }
            }
        }
        inline.push(last);
        let qualified = inline.join("::");
        let file = self.files.get(path)?;
        let node = unique(nodes(file).filter(|n| callable(n) && n["qualifiedName"] == qualified))?;
        Some((node, None))
    }
}
