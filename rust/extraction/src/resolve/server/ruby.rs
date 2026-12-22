// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Rails names its files after its constants, so paths prove the target.
use super::{is_type, nodes, text, unique, Context, Found};
use crate::value::Value;

fn camel(path: &str) -> String {
    path.split('/')
        .map(|part| {
            part.split('_')
                .map(|w| w[..w.len().min(1)].to_uppercase() + &w[w.len().min(1)..])
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("::")
}

fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

impl<'a> Context<'a> {
    pub(super) fn rails(&self, path: &str, hint: &Value) -> Found<'a> {
        let (controller, action) = (text(hint, "controller"), text(hint, "action"));
        let controller = match text(hint, "scope") {
            _ if controller.starts_with('/') => controller.trim_start_matches('/').to_owned(),
            "" => controller.to_owned(),
            scope => format!("{scope}/{controller}"),
        };
        if !controller.is_ascii() {
            return None;
        }
        // An engine or a nested application has its own `app` next to `config`.
        let root = path.find("config/").map_or("", |at| &path[..at]);
        let class = format!("{}Controller", camel(&controller));
        let method = format!("{class}::{action}");
        let direct = format!("{root}app/controllers/{controller}_controller.rb");
        let node = match self.files.get(&direct) {
            Some(file) => unique(nodes(file).filter(|n| n["qualifiedName"] == method))?,
            None => self.member(&method, "ruby")?,
        };
        Some((node, Some(("framework", 0.85))))
    }

    /// `Article` autoloads from `app/models/article.rb`, and so on.
    pub(super) fn constant(&self, site: &Value, name: &str) -> Found<'a> {
        let (class, method) = name
            .split_once('.')
            .map_or((name, None), |(c, m)| (c, Some(m)));
        if !class.starts_with(|c: char| c.is_ascii_uppercase())
            || !class.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return None;
        }
        let own = unique(
            self.named(class, "ruby")
                .filter(|n| is_type(n) || n["kind"] == "module"),
        )?;
        let path = text(own, "filePath");
        let file = snake(class);
        let conventional = [
            ("app/models", 0.8),
            ("app/models/concerns", 0.8),
            ("app/controllers", 0.85),
            ("app/helpers", 0.8),
            ("app/services", 0.8),
            ("app/jobs", 0.8),
            ("app/workers", 0.8),
        ];
        let (_, confidence) = conventional.iter().find(|(directory, _)| {
            let expected = format!("{directory}/{file}.rb");
            path == expected || path.ends_with(&format!("/{expected}"))
        })?;
        if own["qualifiedName"] != class {
            return None;
        }
        if let Some(method) = method.filter(|_| site["referenceKind"] == "calls") {
            let node = self.member(&format!("{class}::{method}"), "ruby")?;
            return Some((node, Some(("qualified-name", 0.85))));
        }
        // A unique constant scores 0.9 by name, above the convention.
        let label = if self.labels.pool(class).len() == 1 {
            ("exact-match", 0.9)
        } else {
            ("framework", *confidence)
        };
        method.is_none().then_some((own, Some(label)))
    }
}
