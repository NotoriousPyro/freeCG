// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Paths that are known without a run: those from the folder of the script, and fixed ones.

use super::Val;

pub(super) fn text(text: &str) -> Val {
    Val::Text(text.replace("''", "'"))
}

fn slashes(text: &str) -> String {
    text.replace('\\', "/")
}

/// The path of a file that a value gives, and whether it starts at the folder of the script.
pub(super) fn file(val: &Val) -> Option<(bool, String)> {
    match val {
        Val::Path(anchored, path) if !path.is_empty() => Some((*anchored, path.clone())),
        Val::Text(text) if !text.contains(['*', '?', ':', '$', '%', '\n']) && !text.is_empty() => {
            let path = slashes(text);
            (!path.starts_with('/')).then_some((false, path))
        }
        _ => None,
    }
}

/// The value of a text with variables in it.
pub(super) fn expand(text: &str, value_of: &dyn Fn(&str) -> Val) -> Val {
    let mut out = String::new();
    let mut anchored = None;
    let mut rest = text;
    while let Some(at) = rest.find(['$', '`']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('`') {
            return Val::None;
        }
        // `$x`, `${x}` or `$($x)`
        let inner = rest[1..].trim_start_matches("($");
        let wrapped = inner.len() < rest.len() - 1;
        let braced = inner.starts_with('{');
        let inner = inner.trim_start_matches('{');
        let end = inner.find(|c: char| !(c.is_alphanumeric() || c == '_'));
        let (name, mut after) = inner.split_at(end.unwrap_or(inner.len()));
        for close in [braced.then_some('}'), wrapped.then_some(')')]
            .into_iter()
            .flatten()
        {
            let Some(next) = after.strip_prefix(close) else {
                return Val::None;
            };
            after = next;
        }
        if name.is_empty() || after.starts_with([':', '[']) {
            return Val::None;
        }
        match value_of(name) {
            Val::Path(from, path) if out.is_empty() && anchored.is_none() => {
                anchored = Some(from);
                out = path;
            }
            Val::Text(text) if !text.contains('$') => out.push_str(&text),
            _ => return Val::None,
        }
        rest = after;
    }
    out.push_str(rest);
    match anchored {
        Some(from) => Val::Path(from, slashes(&out).trim_start_matches('/').to_owned()),
        None => Val::Text(out),
    }
}

pub(super) fn join(first: &Val, child: Option<String>) -> Val {
    let Some(child) = child.filter(|c| !c.contains(['$', '*', ':'])) else {
        return Val::None;
    };
    let on = |path: &str| {
        slashes(&format!("{path}/{child}"))
            .trim_start_matches('/')
            .to_owned()
    };
    match first {
        Val::Path(anchored, path) => Val::Path(*anchored, on(path)),
        Val::Text(path) if !path.contains('$') => Val::Path(false, on(path)),
        _ => Val::None,
    }
}

pub(super) fn parent(val: &Val) -> Val {
    match val {
        Val::Path(anchored, path) => Val::Path(*anchored, above(path)),
        _ => Val::None,
    }
}

fn above(path: &str) -> String {
    let path = path.trim_end_matches('/');
    match path.rsplit('/').next() {
        None | Some("" | "." | "..") => format!("{path}/..").trim_start_matches('/').to_owned(),
        Some(last) => path[..path.len() - last.len()]
            .trim_end_matches('/')
            .to_owned(),
    }
}

pub(super) fn leaf(val: &Val, whole: bool) -> Val {
    match val {
        Val::Path(_, path) if whole && !path.ends_with("..") && !path.is_empty() => {
            Val::Text(path.rsplit('/').next().unwrap_or_default().to_owned())
        }
        _ => Val::None,
    }
}

/// Methods of .NET that make a path from one that is known.
pub(super) fn method(val: &Val, name: &str, args: &[Val]) -> Option<Val> {
    match (val, name) {
        (Val::Type(t), "combine" | "join") if t.to_ascii_lowercase().ends_with("io.path") => {
            let (first, rest) = args.split_first()?;
            let mut out = first.clone();
            for part in rest {
                let Val::Text(text) = part else {
                    return Some(Val::None);
                };
                out = join(&out, Some(text.clone()));
            }
            Some(out)
        }
        (Val::Type(t), "getdirectoryname") if t.to_ascii_lowercase().ends_with("io.path") => {
            Some(parent(args.first()?))
        }
        (Val::Type(t), "getfullpath") if t.to_ascii_lowercase().ends_with("io.path") => {
            args.first().cloned()
        }
        (Val::Path(..) | Val::Text(_), "replace") => {
            let (Val::Text(from), Val::Text(to)) = (args.first()?, args.get(1)?) else {
                return Some(Val::None);
            };
            Some(match val {
                Val::Path(anchored, path) => Val::Path(*anchored, path.replace(&**from, to)),
                Val::Text(path) => Val::Text(path.replace(&**from, to)),
                _ => Val::None,
            })
        }
        _ => None,
    }
}
