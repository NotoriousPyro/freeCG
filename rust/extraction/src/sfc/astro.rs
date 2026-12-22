// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Astro frontmatter and scripts use TypeScript. Preserve block-relative IDs,
//! then translate row positions into the enclosing component.
use super::{append_script, pattern, Bundle, CALL, COMPONENT_TAG, COVERED, SCRIPT};
use crate::value::json;
use regex::Regex;
use std::sync::LazyLock;

static EXPR: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{([^}/][^}]*)\}"));
static OPEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"\{([^}/][^}]*)$"));

pub(super) fn populate(path: &str, source: &str, id: &str, out: &mut Bundle) -> Result<(), String> {
    let lines: Vec<_> = source.split('\n').collect();
    let block = |out: &mut Bundle, id: &str, path: &str, text: &str, offset: usize| {
        append_script(out, id, path, "astro", "typescript", text, offset as u64)
    };
    let mut covered = vec![false; lines.len()];
    let trim = |c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}');
    if let Some(open) = lines
        .iter()
        .position(|s| !s.trim_matches(trim).is_empty())
        .filter(|&i| lines[i].trim_matches(trim) == "---")
    {
        if let Some(close) = (open + 1..lines.len()).find(|&i| lines[i].trim_matches(trim) == "---")
        {
            covered[open..=close].fill(true);
            block(out, id, path, &lines[open + 1..close].join("\n"), open + 1)?;
        }
    }
    let starts: Vec<_> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let line_at = |pos| starts.partition_point(|&i| i <= pos) - 1;
    for cap in SCRIPT.captures_iter(source) {
        block(out, id, path, &cap[2], line_at(cap.get(2).unwrap().start()))?;
    }
    for m in COVERED.find_iter(source) {
        covered[line_at(m.start())..=line_at(m.end())].fill(true);
    }
    let refs = &mut out.refs;
    let visible = lines.iter().enumerate().filter(|(i, _)| !covered[*i]);
    for (i, line) in visible.clone() {
        let mut calls = |offset: usize, expr: &str| {
            let base = line[..offset].encode_utf16().count();
            for cap in CALL.captures_iter(expr) {
                if matches!(&cap[1], "if" | "await" | "function") {
                    continue;
                }
                let column = base + expr[..cap.get(0).unwrap().start()].encode_utf16().count();
                refs.push(json!({"fromNodeId":id,"referenceName":&cap[1],"referenceKind":"calls","filePath":path,"language":"astro","line":i+1,"column":column}));
            }
        };
        for cap in EXPR.captures_iter(line) {
            calls(cap.get(0).unwrap().start(), &cap[1]);
        }
        if let Some(cap) = OPEN.captures(&EXPR.replace_all(line, "")) {
            calls(line.rfind('{').unwrap(), &cap[1]);
        }
    }
    for (i, line) in visible {
        for cap in COMPONENT_TAG.captures_iter(line) {
            if matches!(&cap[1], "Fragment" | "Code" | "Debug") {
                continue;
            }
            refs.push(json!({"fromNodeId":id,"referenceName":&cap[1],"referenceKind":"references","filePath":path,
                "language":"astro","line":i+1,"column":line[..cap.get(1).unwrap().start()].encode_utf16().count()}));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::extract;
    #[test]
    fn template_columns_and_order() {
        let result = extract(
            "X.astro",
            "astro",
            "<style>{skip()}</style>\n\u{1f600}<Card>{go()}</Card>\n<Fragment>{items.map(",
        )
        .unwrap();
        let refs = result["unresolvedReferences"].as_array().unwrap();
        assert_eq!(refs.len(), 3);
        assert_eq!(refs[0]["column"], 8);
        assert_eq!(refs[1]["referenceName"], "items.map");
        assert_eq!(refs[2]["column"], 3);
    }
}
