// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Laravel controllers and models, Drupal handlers and hooks, by full name.
use super::{callable, nodes, text, unique, Context, Found};
use crate::value::Value;

/// The namespace separator before the short name is `::` in the graph.
fn full(node: &Value) -> String {
    text(node, "qualifiedName").replace("::", "\\")
}

impl<'a> Context<'a> {
    fn php_class(&self, name: &str) -> Option<&'a Value> {
        let name = name.trim_start_matches('\\');
        let short = name.rsplit('\\').next()?;
        unique(
            self.named(short, "php")
                .filter(|n| n["kind"] == "class" && full(n) == name),
        )
    }

    fn php_method(&self, class: &Value, name: &str) -> Option<&'a Value> {
        let qualified = format!("{}::{name}", text(class, "qualifiedName"));
        let file = self.files.get(text(class, "filePath"))?;
        unique(nodes(file).filter(|n| callable(n) && n["qualifiedName"] == qualified))
    }

    /// Expand a class name through the `use` statements of its file.
    fn php_import(&self, path: &str, name: &str) -> Option<String> {
        let (head, tail) = name.split_at(name.find('\\').unwrap_or(name.len()));
        let imports = nodes(self.files.get(path)?).filter(|n| n["kind"] == "import");
        unique(imports.filter_map(|n| {
            let target = text(n, "name").trim_start_matches('\\');
            let alias = text(n, "signature")
                .trim_end_matches(';')
                .rsplit_once(" as ")
                .map(|(_, alias)| alias.trim());
            let local = alias.or(target.rsplit('\\').next())?;
            (local == head).then(|| format!("{target}{tail}"))
        }))
    }

    pub(super) fn laravel(&self, path: &str, hint: &Value) -> Found<'a> {
        let written = hint["class"].as_str()?;
        let literal = hint["literal"] == true;
        let imported = if literal || written.starts_with('\\') {
            None
        } else {
            self.php_import(path, written)
        };
        let class = if let Some(name) = imported {
            self.php_class(&name)?
        } else {
            // Older applications give routes a controller namespace.
            let prefixed = format!("App\\Http\\Controllers\\{written}");
            self.php_class(written)
                .or_else(|| self.php_class(&prefixed))
                .or_else(|| {
                    unique(self.named(written, "php").filter(|n| {
                        n["kind"] == "class" && text(n, "filePath").contains("Controllers")
                    }))
                })?
        };
        match hint["method"].as_str() {
            Some(name) => Some((self.php_method(class, name)?, Some(("framework", 0.9)))),
            None => Some((class, None)),
        }
    }

    /// `User::active()` where `User` is an application model.
    pub(super) fn model(&self, path: &str, name: &str) -> Found<'a> {
        let (written, method) = name.split_once('.')?;
        if !written.starts_with(|c: char| c.is_ascii_uppercase()) {
            return None;
        }
        let name = self.php_import(path, written).or_else(|| {
            let space = nodes(self.files.get(path)?).find(|n| n["kind"] == "namespace")?;
            Some(format!("{}\\{written}", text(space, "name")))
        })?;
        let class = self.php_class(&name)?;
        let file = text(class, "filePath");
        let conventional = [
            format!("app/Models/{written}.php"),
            format!("app/{written}.php"),
        ];
        if !conventional
            .iter()
            .any(|c| file == c || file.ends_with(&format!("/{c}")))
        {
            return None;
        }
        Some((
            self.php_method(class, method)?,
            Some(("qualified-name", 0.85)),
        ))
    }

    pub(super) fn drupal(&self, site: &Value) -> Found<'a> {
        let name = site["referenceName"].as_str()?;
        if name.starts_with("hook_") {
            let hook = unique(self.named(name, "php").filter(|n| n["kind"] == "function"))?;
            return (hook["id"] != site["fromNodeId"]).then_some((hook, None));
        }
        let (class, method) = match name.split_once(':') {
            Some((class, method)) => (class, Some(method.trim_start_matches(':'))),
            None => (name, None),
        };
        if !class.contains('\\') {
            return None;
        }
        let class = self.php_class(class)?;
        let Some(method) = method else {
            return Some((class, Some(("framework", 0.85))));
        };
        Some(match self.php_method(class, method) {
            Some(node) => (node, Some(("framework", 0.9))),
            // Possibly inherited. The class is still the handler's.
            None => (class, Some(("framework", 0.7))),
        })
    }
}
