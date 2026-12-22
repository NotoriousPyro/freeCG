// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Python views, followed through the module's own import statements.
use super::{nodes, text, unique, Context, Found};
use serde_json::Value;

const DEPTH: usize = 8;

/// `(module, original, local)`. A plain import has an empty original.
fn bindings(import: &Value) -> Vec<(String, String, String)> {
    let code: String = text(import, "signature")
        .lines()
        .map(|line| {
            line.split('#')
                .next()
                .unwrap_or_default()
                .trim_end_matches('\\')
        })
        .collect::<Vec<_>>()
        .join(" ");
    let module = text(import, "name").to_owned();
    let (plain, list) = match code.trim_start().strip_prefix("from ") {
        Some(rest) => match rest.split_once(" import") {
            Some((_, list)) => (false, list),
            None => return Vec::new(),
        },
        None => (
            true,
            code.trim_start()
                .strip_prefix("import ")
                .unwrap_or_default(),
        ),
    };
    list.trim()
        .trim_matches(['(', ')'])
        .split(',')
        .filter_map(|item| {
            let words: Vec<_> = item.split_whitespace().collect();
            let (name, local) = match words.as_slice() {
                [name] => (*name, *name),
                [name, "as", alias] => (*name, *alias),
                _ => return None,
            };
            Some(if plain {
                (name.into(), String::new(), local.into())
            } else {
                (module.clone(), name.into(), local.into())
            })
        })
        .collect()
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

impl<'a> Context<'a> {
    /// Relative imports are exact. Absolute ones search every directory above
    /// the importer, since the project root may be any of them.
    fn python_module(&self, path: &str, module: &str) -> Option<(&'a str, &'a Value)> {
        let rest = module.trim_start_matches('.');
        let dots = module.len() - rest.len();
        let mut base = directory(path);
        let mut bases = Vec::new();
        if dots > 0 {
            for _ in 1..dots {
                if base.is_empty() {
                    return None;
                }
                base = directory(base);
            }
            bases.push(base);
        } else {
            bases.push(base);
            while !base.is_empty() {
                base = directory(base);
                bases.push(base);
            }
        }
        let tail = rest.replace('.', "/");
        unique(bases.into_iter().filter_map(|base| {
            let stem = [base, &tail]
                .iter()
                .filter(|p| !p.is_empty())
                .copied()
                .collect::<Vec<_>>()
                .join("/");
            [format!("{stem}/__init__.py"), format!("{stem}.py")]
                .iter()
                .find_map(|p| self.files.get_key_value(p.trim_start_matches('/')))
                .map(|(k, v)| (k.as_str(), v))
        }))
    }

    fn python_symbol(&self, path: &str, expr: &str, depth: usize) -> Option<&'a Value> {
        if depth > DEPTH {
            return None;
        }
        let file = self.files.get(path)?;
        let (head, tail) = expr.split_once('.').unwrap_or((expr, ""));
        let declared: Vec<_> = nodes(file)
            .filter(|n| matches!(text(n, "kind"), "function" | "class" | "variable"))
            .filter(|n| n["qualifiedName"] == head)
            .collect();
        let imports: Vec<_> = nodes(file)
            .filter(|n| n["kind"] == "import" && n["qualifiedName"] == n["name"])
            .flat_map(bindings)
            .collect();
        let mut bound: Vec<_> = imports
            .iter()
            .filter(|(module, original, local)| {
                if original.is_empty() && local == module {
                    // `import a.b` binds `a`, so the expression spells it out.
                    format!("{expr}.").starts_with(&format!("{module}."))
                } else {
                    local == head && original != "*"
                }
            })
            .collect();
        bound.dedup();
        if !declared.is_empty() {
            let node = unique(declared.into_iter())?;
            return (bound.is_empty() && tail.is_empty() && node["kind"] != "variable")
                .then_some(node);
        }
        if bound.is_empty() {
            let stars = imports.iter().filter(|(_, original, _)| original == "*");
            return unique(stars.filter_map(|(module, ..)| {
                let (target, _) = self.python_module(path, module)?;
                self.python_symbol(target, expr, depth + 1)
            }));
        }
        let (module, original, local) = unique(bound.into_iter())?;
        if original.is_empty() {
            let rest = if local == module {
                expr.strip_prefix(module.as_str())?.strip_prefix('.')?
            } else {
                tail
            };
            let (target, _) = self.python_module(path, module)?;
            return self.python_symbol(target, rest, depth + 1);
        }
        let dot = if module.ends_with('.') { "" } else { "." };
        if let Some((target, _)) = self.python_module(path, &format!("{module}{dot}{original}")) {
            return self.python_symbol(target, tail, depth + 1);
        }
        let (target, _) = self.python_module(path, module)?;
        if target == path || !tail.is_empty() {
            return None;
        }
        self.python_symbol(target, original, depth + 1)
    }

    pub(super) fn python(&self, path: &str, hint: &Value) -> Found<'a> {
        if let Some(module) = hint["module"].as_str() {
            let (_, file) = self.python_module(path, module)?;
            let node = nodes(file).find(|n| n["kind"] == "file")?;
            return Some((node, Some(("import", 0.9))));
        }
        if let Some(node) = self.node(path, &hint["handler"]) {
            return Some((node, None));
        }
        Some((self.python_symbol(path, hint["expr"].as_str()?, 0)?, None))
    }

    /// `QuerySet` calls `self._iterable_class(self)`, by default ModelIterable.
    pub(super) fn iterable(&self) -> Found<'a> {
        let class = unique(
            self.named("ModelIterable", "python")
                .filter(|n| n["kind"] == "class"),
        )?;
        let qualified = format!("{}::__iter__", text(class, "qualifiedName"));
        let file = self.files.get(text(class, "filePath"))?;
        let method = unique(nodes(file).filter(|n| n["qualifiedName"] == qualified))?;
        Some((method, Some(("framework", 0.7))))
    }
}
