// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Paths of Terragrunt that are known without a run.
//!
//! A path is `{"from": START, "up": NAME, "dirs": N, "rest": TEXT}`. It starts at the folder of
//! the file (`own`), at the root of the repository (`root`), or at the first folder above that
//! has a file `up`. `dirs` counts how often `dirname` was asked.

use crate::value::{json, Value};

struct Path {
    from: &'static str,
    up: String,
    dirs: u64,
    rest: String,
}

type Known<'k> = &'k dyn Fn(&str) -> Option<String>;

/// The path that an expression gives.
pub fn read(text: &str, known: Known) -> Option<Value> {
    value(eval(text, known, 0)?)
}

/// The path that the first argument in `(a, b)` gives.
pub fn first(text: &str, known: Known) -> Option<Value> {
    let inner = text.trim().strip_prefix('(')?;
    value(eval(argument(inner)?, known, 0)?)
}

fn value(path: Path) -> Option<Value> {
    (path.from != "text" || !path.rest.contains(':') && !path.rest.starts_with('/')).then(|| {
        let from = if path.from == "text" {
            "own"
        } else {
            path.from
        };
        json!({"from": from, "up": path.up, "dirs": path.dirs, "rest": path.rest})
    })
}

/// The text up to the comma or bracket that ends an argument.
fn argument(text: &str) -> Option<&str> {
    let (mut depth, mut quoted) = (0, false);
    for (at, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' if depth > 0 => depth -= 1,
            ')' | '}' | ']' | ',' if depth == 0 && !quoted => return Some(&text[..at]),
            _ => {}
        }
    }
    None
}

fn eval(text: &str, known: Known, depth: usize) -> Option<Path> {
    let text = text.trim();
    if depth > 8 {
        return None;
    }
    let start = |from| Path {
        from,
        up: String::new(),
        dirs: 0,
        rest: String::new(),
    };
    let plain = |rest: &str| Path {
        rest: rest.into(),
        ..start("text")
    };
    if let Some(name) = text.strip_prefix("local.") {
        return Some(plain(&known(name)?));
    }
    if let Some(inner) = text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        let Some(open) = inner.find("${") else {
            return Some(plain(inner));
        };
        let expression = argument(&inner[open + 2..])?;
        let after = &inner[open + 2 + expression.len() + 1..];
        let mut path = eval(expression, known, depth + 1)?;
        if open > 0 {
            if path.from != "text" {
                return None;
            }
            path.rest.insert_str(0, &inner[..open]);
        }
        let rest = eval(&format!("\"{after}\""), known, depth + 1)?;
        if rest.from != "text" {
            return None;
        }
        path.rest += &rest.rest;
        return Some(path);
    }
    let (name, inner) = text.split_once('(')?;
    match name.trim() {
        "get_terragrunt_dir" | "get_original_terragrunt_dir" => Some(start("own")),
        "get_repo_root" | "get_path_to_repo_root" => Some(start("root")),
        "find_in_parent_folders" => {
            let name = argument(inner)?.trim();
            let name = match name.is_empty() {
                true => "terragrunt.hcl".into(),
                false => {
                    let name = eval(name, known, depth + 1)?;
                    (name.from == "text").then_some(name.rest)?
                }
            };
            Some(Path {
                up: name,
                ..start("up")
            })
        }
        "dirname" => {
            let mut path = eval(argument(inner)?, known, depth + 1)?;
            if path.from == "text" || !path.rest.is_empty() {
                return None;
            }
            path.dirs += 1;
            Some(path)
        }
        _ => None,
    }
}
