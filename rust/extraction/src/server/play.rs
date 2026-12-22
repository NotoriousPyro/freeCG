// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Play `conf/routes`. Scala nodes carry no package, so record it per file.
use super::{re, Found, Source, Spec};
use crate::value::json;

pub(super) fn routes_file(path: &str) -> bool {
    path == "conf/routes" || path.ends_with("/conf/routes") || path.ends_with(".routes")
}

pub(super) fn package(source: &str, out: &mut Found) {
    let parts: Vec<_> = re!(r"(?m)^package[ \t]+([\w.]+)[ \t]*\r?$")
        .captures_iter(source)
        .map(|c| c[1].to_owned())
        .collect();
    if !parts.is_empty() {
        out.hints.insert("package".into(), parts.join(".").into());
    }
}

pub(super) fn extract(src: &Source<'_>, out: &mut Found) {
    for (i, line) in src.raw.split('\n').enumerate() {
        let Some(found) =
            re!(r"^(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+(\S+)\s+(.+)$").captures(line.trim())
        else {
            continue;
        };
        let action = found[3].split('(').next().unwrap_or_default().trim();
        let parts: Vec<_> = action.split('.').filter(|p| !p.is_empty()).collect();
        let [.., class, method] = parts.as_slice() else {
            continue;
        };
        let (verb, path, line) = (&found[1], &found[2], i + 1);
        let id = out.node(
            src,
            Spec {
                prefix: "route",
                parts: &[src.path, &line.to_string(), verb, path],
                kind: "route",
                name: &format!("{verb} {path}"),
                qualified: &format!("{}::{verb}:{path}", src.path),
                line,
                end: 0,
                language: "scala",
            },
        );
        let owner = parts[..parts.len() - 1].join(".");
        let hint = json!({"class": owner.trim_start_matches('@'), "method": method});
        let name = format!("{class}.{method}");
        out.site("play", &id, ("references", &name), line, hint);
    }
}
