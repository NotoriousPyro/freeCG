// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Paths of scripts that are known without a run.

use super::{children, Reader};
use tree_sitter::Node;

/// What is known about a word.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Val {
    None,
    Text(String),
    /// A path from the folder of the script, or from the root of the project.
    Path(bool, String),
    /// The end of a path whose start only a run knows.
    End(String),
}

/// How a path starts (`own`, `root`, `plain` or `end`) and the path.
pub(super) fn file(val: &Val) -> Option<(&'static str, String)> {
    let (how, path) = match val {
        Val::Path(true, path) => ("own", path),
        Val::Path(false, path) => ("root", path),
        Val::Text(path) if path.contains('/') || path.ends_with("sh") => ("plain", path),
        Val::End(path) => ("end", path),
        _ => return None,
    };
    let path = path.trim_start_matches("./");
    let odd = path.contains(['*', '?', '$', '`', '\n', ' ', '~']) || path.is_empty();
    // An end needs a folder and an extension, or too many files could be meant.
    let named = path.ends_with(".sh") || path.ends_with(".bash");
    let short = how == "end" && !(path.contains('/') && named);
    (!odd && !short && !path.starts_with('/')).then(|| (how, path.to_owned()))
}

fn parent(val: Val) -> Val {
    let up = |path: String| {
        let path = path.trim_end_matches('/');
        match path.rsplit('/').next() {
            None | Some("" | "." | "..") => format!("{path}/..").trim_start_matches('/').to_owned(),
            Some(last) => path[..path.len() - last.len()]
                .trim_end_matches('/')
                .to_owned(),
        }
    };
    match val {
        Val::Path(own, path) => Val::Path(own, up(path)),
        _ => Val::None,
    }
}

fn joined(first: Val, next: Val) -> Val {
    match (first, next) {
        (Val::Text(a), Val::Text(b)) => Val::Text(a + &b),
        (Val::Path(own, a), Val::Text(b)) if a.is_empty() => {
            Val::Path(own, b.trim_start_matches('/').to_owned())
        }
        (Val::Path(own, a), Val::Text(b)) => Val::Path(own, a + &b),
        (Val::End(a), Val::Text(b)) => Val::End(a + &b),
        // What is not known ends at a `/`.
        (_, Val::Text(b)) if b.starts_with('/') => Val::End(b[1..].to_owned()),
        // `/$name/` in the middle: only what stands behind it counts.
        _ => Val::None,
    }
}

impl Reader<'_> {
    pub(super) fn value(&self, node: Node<'_>, depth: usize) -> Val {
        if depth > 20 {
            return Val::None;
        }
        match node.kind() {
            "word" | "string_content" | "number" => Val::Text(self.text(node).replace('\\', "")),
            "raw_string" => Val::Text(self.text(node).trim_matches('\'').to_owned()),
            "string" | "concatenation" => {
                let mut out = Val::Text(String::new());
                let mut fresh = true;
                for part in children(node) {
                    let val = self.value(part, depth + 1);
                    out = match (fresh, val) {
                        (true, val) => val,
                        (_, Val::Text(text)) => joined(out, Val::Text(text)),
                        _ => Val::None,
                    };
                    fresh = false;
                }
                out
            }
            "simple_expansion" => self.value_of(self.text(node).trim_start_matches('$')),
            "expansion" => {
                let text = self.text(node);
                let inner = text.trim_start_matches("${").trim_end_matches('}');
                let end = inner.find(|c: char| !(c.is_alphanumeric() || c == '_'));
                let (name, rest) = inner.split_at(end.unwrap_or(inner.len()));
                let val = self.value_of(name);
                match rest.trim_start_matches("[0]") {
                    "" => val,
                    "%/*" => parent(val),
                    rest if rest.starts_with([':', '-']) && !rest.starts_with("::") => {
                        // `${X:-default}`
                        let default = rest.trim_start_matches([':', '-']);
                        match val {
                            Val::None if !default.contains('$') => Val::None,
                            val => val,
                        }
                    }
                    _ => Val::None,
                }
            }
            "command_substitution" => self.substitution(node, depth + 1),
            _ => Val::None,
        }
    }

    fn value_of(&self, name: &str) -> Val {
        match name {
            "0" | "BASH_SOURCE" => {
                let path = self.sheet.path;
                Val::Path(true, path.rsplit('/').next().unwrap_or(path).to_owned())
            }
            "BATS_TEST_DIRNAME" => Val::Path(true, String::new()),
            "BATS_TEST_FILENAME" => self.value_of("0"),
            "PWD" => Val::Path(false, String::new()),
            _ => match self.values.get(name) {
                Some(Some(val)) => val.clone(),
                _ => Val::None,
            },
        }
    }

    /// `$(dirname X)`, `$(cd X && pwd)` and the like.
    fn substitution(&self, node: Node<'_>, depth: usize) -> Val {
        let mut commands = Vec::new();
        let mut open = children(node);
        while let Some(part) = open.pop() {
            match part.kind() {
                "command" => commands.push(part),
                "list" | "redirected_statement" | "subshell" => open.extend(children(part)),
                "file_redirect" | "comment" => {}
                _ => return Val::None,
            }
        }
        commands.sort_by_key(Node::start_byte);
        let mut at = Val::Path(false, String::new());
        let mut last = Val::None;
        for command in commands {
            let name = command
                .child_by_field_name("name")
                .map_or("", |n| self.text(n));
            let mut args = children(command).into_iter().skip(1);
            let arg = args.find(|a| {
                let text = self.text(*a);
                !(text.starts_with('-') || a.kind() == "file_redirect")
            });
            let val = arg.map(|a| self.value(a, depth));
            match (name, val) {
                ("cd" | "pushd", Some(Val::Text(path))) => at = joined_folder(at, &path),
                ("cd" | "pushd", Some(val)) => at = val,
                ("pwd", _) => last = at.clone(),
                ("dirname", Some(val)) => last = parent(val),
                ("realpath" | "readlink" | "greadlink" | "echo", Some(val)) => last = val,
                ("git", _) if self.text(command).contains("--show-toplevel") => {
                    last = Val::Path(false, String::new());
                }
                _ => return Val::None,
            }
        }
        last
    }
}

fn joined_folder(base: Val, path: &str) -> Val {
    joined(base, Val::Text(format!("/{path}")))
}
