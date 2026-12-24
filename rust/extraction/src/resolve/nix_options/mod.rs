// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Nix module-system option wiring, a port of `nixOptionPathEdges` in
//! SpannerCG's `src/resolution/callback-synthesizer.ts`. Each config write links to the
//! option declaration with the longest static-segment prefix of its path.
//! At least two segments must match, a path declared in several files gets no
//! edge, and submodule-internal `options` blocks are quarantined.
use super::{nodes, Files};
use crate::value::{json, Value};
use std::collections::{BTreeMap, HashSet};

/// A sentinel no real segment can spell.
const SUBMODULE: &str = "\0submodule";

/// The static head of an attribute path. Quoted segments stay verbatim, with
/// their quotes. Interpolation or anything else unusual ends the prefix.
fn leading_plain_segments(name: &str) -> Vec<&str> {
    let bytes = name.as_bytes();
    let mut segments = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'"' {
                if bytes[j] == b'\\' {
                    j += 1;
                }
                j += 1;
            }
            if j >= bytes.len() {
                return segments;
            }
            let token = &name[i..=j];
            if token.contains("${") {
                return segments;
            }
            segments.push(token);
            i = j + 1;
            if i >= bytes.len() {
                break;
            }
            if bytes[i] != b'.' {
                return segments;
            }
            i += 1;
            continue;
        }
        let mut j = i;
        while j < bytes.len() && bytes[j] != b'.' {
            if bytes[j] == b'"' || bytes[j..].starts_with(b"${") {
                return segments;
            }
            j += 1;
        }
        let segment = &name[i..j];
        let head = |c: char| c.is_ascii_alphabetic() || c == '_';
        let tail = |c: char| c.is_ascii_alphanumeric() || "_'-".contains(c);
        if !segment.starts_with(head) || !segment.chars().all(tail) {
            return segments;
        }
        segments.push(segment);
        i = j + 1;
    }
    segments
}

#[derive(Clone)]
struct Binding<'a> {
    id: &'a str,
    path: &'a str,
    start: u64,
    end: u64,
    segments: Vec<&'a str>,
}

fn binding(node: &Value) -> Option<Binding<'_>> {
    if node["language"] != "nix" {
        return None;
    }
    let segments = leading_plain_segments(node["name"].as_str()?);
    if segments.is_empty() {
        return None;
    }
    Some(Binding {
        id: node["id"].as_str()?,
        path: node["filePath"].as_str()?,
        start: node["startLine"].as_u64()?,
        end: node["endLine"].as_u64()?,
        segments,
    })
}

/// Heuristic `references` edges from config writes to option declarations.
pub(super) fn edges(files: &Files) -> Vec<Value> {
    let mut declarations: BTreeMap<String, Vec<Binding>> = BTreeMap::new();
    let mut writes = Vec::new();
    for file in files.values() {
        // The reference database holds one row per id, the last one stored.
        let mut seen = HashSet::new();
        let mut unique: Vec<_> = nodes(file)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .filter(|n| n["id"].as_str().is_some_and(|id| seen.insert(id)))
            .collect();
        unique.reverse();
        // Variables before functions, as the reference streams them.
        let mut bindings: Vec<_> = ["variable", "function"]
            .iter()
            .flat_map(|kind| unique.iter().filter(move |n| n["kind"] == *kind))
            .filter_map(|n| binding(n))
            .collect();
        // Stable, outermost first.
        bindings.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        classify(bindings, &mut declarations, &mut writes);
    }

    let mut edges = Vec::new();
    for write in writes {
        let segments = match write.segments.split_first() {
            Some((&"config", rest)) => rest,
            _ => &write.segments[..],
        };
        // The longest declared prefix decides, even when it is ambiguous.
        let Some((option, candidates)) = (2..=segments.len().min(6)).rev().find_map(|length| {
            let option = segments[..length].join(".");
            let candidates = declarations.get(&option)?;
            Some((option, candidates))
        }) else {
            continue;
        };
        let target = &candidates[0];
        if candidates.iter().any(|c| c.path != target.path) || target.id == write.id {
            continue;
        }
        edges.push(json!({
            "source": write.id,
            "target": target.id,
            "kind": "references",
            "line": write.start,
            "provenance": "heuristic",
            "metadata": {
                "synthesizedBy": "nix-option-path",
                "optionPath": option,
                "registeredAt": format!("{}:{}", target.path, target.start)
            }
        }));
    }
    edges
}

/// Split one file's sorted bindings into declarations and config writes,
/// composing nested declaration paths along a stack of open option spans.
fn classify<'a>(
    bindings: Vec<Binding<'a>>,
    declarations: &mut BTreeMap<String, Vec<Binding<'a>>>,
    writes: &mut Vec<Binding<'a>>,
) {
    let mut stack: Vec<(u64, u64, Vec<&str>)> = Vec::new();
    for binding in bindings {
        while stack.last().is_some_and(|(_, end, _)| *end < binding.start) {
            stack.pop();
        }
        // Equal line spans cannot be told apart, so they do not nest.
        let enclosing = stack
            .last()
            .filter(|(start, end, _)| {
                binding.start >= *start
                    && binding.end <= *end
                    && (binding.start, binding.end) != (*start, *end)
            })
            .map(|(_, _, prefix)| prefix);
        let path = if binding.segments[0] == "options" {
            match enclosing {
                Some(_) => vec![SUBMODULE],
                None => binding.segments[1..].to_vec(),
            }
        } else if let Some(prefix) = enclosing {
            [prefix.as_slice(), &binding.segments].concat()
        } else {
            if binding.segments.len() >= 2 {
                writes.push(binding);
            }
            continue;
        };
        if path.len() >= 2 && !path.contains(&SUBMODULE) {
            declarations
                .entry(path.join("."))
                .or_default()
                .push(binding.clone());
        }
        stack.push((binding.start, binding.end, path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bindings are `(name, startLine, endLine)`; ids are `path:name`.
    type Binding<'a> = (&'a str, u64, u64);

    fn files(list: &[(&str, &[Binding<'_>])]) -> Files {
        list.iter()
            .map(|(path, bindings)| {
                let nodes: Vec<_> = bindings
                    .iter()
                    .map(|(name, start, end)| {
                        json!({"id":format!("{path}:{name}"),"kind":"variable","name":name,
                            "language":"nix","filePath":path,"startLine":start,"endLine":end})
                    })
                    .collect();
                ((*path).to_owned(), json!({ "nodes": nodes }))
            })
            .collect()
    }

    fn links(files: &Files) -> Vec<(String, String, String)> {
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        edges(files)
            .iter()
            .map(|e| {
                (
                    text(&e["source"]),
                    text(&e["target"]),
                    text(&e["metadata"]["optionPath"]),
                )
            })
            .collect()
    }

    fn link(source: &str, target: &str, path: &str) -> (String, String, String) {
        (source.into(), target.into(), path.into())
    }

    #[test]
    fn segments_stop_at_the_first_dynamic_part() {
        for (name, expected) in [
            ("a.b-c.d'", &["a", "b-c", "d'"][..]),
            (r#"a."b.c".d"#, &["a", r#""b.c""#, "d"]),
            (r#"a."q\"x""#, &["a", r#""q\"x""#]),
            ("a.${x}.c", &["a"]),
            (r#"a."${x}".c"#, &["a"]),
            (r#"a."open"#, &["a"]),
            (r#"a."b"c"#, &["a", r#""b""#]),
            ("a.1b", &["a"]),
            ("a..b", &["a"]),
            ("${x}.a", &[]),
        ] {
            assert_eq!(leading_plain_segments(name), expected, "{name}");
        }
    }

    #[test]
    fn config_writes_link_to_flat_declarations() {
        let files = files(&[
            ("decl.nix", &[("options.launchd.user.agents", 3, 7)]),
            (
                "use.nix",
                &[
                    ("config", 3, 9),
                    ("launchd.user.agents.yabai", 4, 7),
                    ("config.launchd.user.agents.x", 10, 10),
                ],
            ),
        ]);
        let target = "decl.nix:options.launchd.user.agents";
        let found = edges(&files);
        assert_eq!(found.len(), 2);
        assert_eq!(
            found[0],
            json!({"source":"use.nix:launchd.user.agents.yabai","target":target,
                "kind":"references","line":4,"provenance":"heuristic",
                "metadata":{"synthesizedBy":"nix-option-path",
                    "optionPath":"launchd.user.agents","registeredAt":"decl.nix:3"}})
        );
        assert_eq!(found[1]["target"], target);
    }

    #[test]
    fn nested_declarations_compose_and_longest_prefix_wins() {
        let files = files(&[
            (
                "m.nix",
                &[
                    ("options", 3, 14),
                    ("programs.git", 4, 13),
                    ("enable", 5, 8),
                    ("signing.key", 9, 12),
                ],
            ),
            (
                "u.nix",
                &[
                    ("programs.git.enable", 3, 3),
                    ("programs.git.signing.key", 4, 4),
                ],
            ),
        ]);
        assert_eq!(
            links(&files),
            [
                link(
                    "u.nix:programs.git.enable",
                    "m.nix:enable",
                    "programs.git.enable"
                ),
                link(
                    "u.nix:programs.git.signing.key",
                    "m.nix:signing.key",
                    "programs.git.signing.key"
                ),
            ]
        );
    }

    #[test]
    fn quoted_writes_match_only_their_own_declaration() {
        let files = files(&[
            (
                "d.nix",
                &[
                    (r#"options.s.domain."a.b""#, 1, 3),
                    (r#"options.s.domain."c.d""#, 4, 6),
                ],
            ),
            (
                "w.nix",
                &[(r#"s.domain."c.d""#, 1, 1), (r#"s.domain."e.f""#, 2, 2)],
            ),
        ]);
        assert_eq!(
            links(&files),
            [link(
                r#"w.nix:s.domain."c.d""#,
                r#"d.nix:options.s.domain."c.d""#,
                r#"s.domain."c.d""#
            )]
        );
    }

    #[test]
    fn ambiguous_dynamic_and_short_paths_stay_unlinked() {
        let files = files(&[
            (
                "a.nix",
                &[("options.services.dup", 1, 1), ("options.services", 2, 2)],
            ),
            ("b.nix", &[("options.services.dup", 3, 5)]),
            ("m.nix", &[("options.meta", 3, 5)]),
            (
                "w.nix",
                &[
                    ("services.dup.enable", 3, 3),
                    ("services.${name}.enable", 4, 4),
                    ("meta.maintainers", 5, 5),
                ],
            ),
        ]);
        assert!(edges(&files).is_empty());
    }

    #[test]
    fn submodule_options_are_quarantined() {
        let files = files(&[
            (
                "a.nix",
                &[
                    ("options.launchd.agents", 3, 12),
                    ("options", 5, 10),
                    ("command.text", 6, 9),
                ],
            ),
            (
                "w.nix",
                &[("command.text", 3, 3), ("launchd.agents.app", 4, 4)],
            ),
        ]);
        assert_eq!(
            links(&files),
            [link(
                "w.nix:launchd.agents.app",
                "a.nix:options.launchd.agents",
                "launchd.agents"
            )]
        );
    }
}
