// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Files that a query names and the index does not have. The answer says so, and their
//! names are not taken for symbols.
use super::{
    explore::{few_words, without},
    tools::Outcome,
};
use crate::workspace::Workspace;
use freecg_worktrees::inventory;
use std::path::{Component, Path};

/// Files that one answer tells about.
const MOST: usize = 12;

/// Endings of files that are in many projects and not indexed.
const OTHER: &str = "json jsonc json5 jsonl ndjson toml md mdx rst adoc txt log csv tsv xml xsd xsl svg \
    html htm css scss sass less lock ini cfg conf env ps1 bat cmd vcxproj csproj vbproj fsproj sln slnx \
    props targets resx plist pbxproj xcconfig cmake mk gn gni bzl proto graphql gql snap patch diff pdf \
    png jpg gif ico zip";

/// Those of them that no language uses for the name of a member.
const TEXTS: [&str; 5] = ["md", "mdx", "rst", "adoc", "toml"];

struct Named<'q> {
    word: &'q str,
    path: String,
}

/// Words like `limits.json` or `tools/paint.py:12` that no indexed file ends with.
fn named<'q>(work: &Workspace, query: &'q str) -> Outcome<Vec<Named<'q>>> {
    let mut out: Vec<Named> = Vec::new();
    let quotes = |c: char| c.is_whitespace() || ",;`'\"()<>[]{}|?*=!".contains(c);
    for word in query.split(quotes).take(200) {
        let word = word.trim_end_matches(['.', ':']);
        let mut path = word;
        // A line or a range of lines.
        while let Some((start, end)) = path.rsplit_once(':') {
            if start.len() < 2 || end.contains(|c: char| !c.is_ascii_digit() && c != '-') {
                break;
            }
            path = start;
        }
        let path = path.replace('\\', "/");
        let path = path.trim_start_matches("./");
        let name = path.rsplit('/').next().unwrap_or(path);
        let Some((stem, end)) = name.rsplit_once('.') else {
            continue;
        };
        let plain = |c: char| c.is_alphanumeric() || "_-+.@".contains(c);
        let shaped = (1..=10).contains(&end.len())
            && end.starts_with(|c: char| c.is_ascii_alphabetic())
            && end.chars().all(|c| c.is_ascii_alphanumeric())
            && stem.contains(char::is_alphanumeric)
            && name.chars().all(plain)
            && !path.contains(':')
            && (Path::new(path).components()).all(|c| matches!(c, Component::Normal(_)));
        let tail = format!("/{path}");
        if !shaped
            || out.iter().any(|n| n.path == path)
            || (work.catalog.files().iter()).any(|f| f.path == path || f.path.ends_with(&tail))
        {
            continue;
        }
        // `Tracker.ready` names a member, and so can `response.json`.
        let kind = end.to_ascii_lowercase();
        let known =
            OTHER.split_whitespace().any(|o| o == kind) || inventory::language(path).is_some();
        if known || work.catalog.named(end)?.is_empty() {
            out.push(Named {
                word,
                path: path.to_owned(),
            });
        }
        if out.len() == MOST {
            break;
        }
    }
    Ok(out)
}

/// The query without such files, and what to say about them. A question keeps their names,
/// since `composer.json` also says what it is about.
pub fn take(work: &Workspace, query: &str) -> Outcome<(String, String)> {
    let named = named(work, query)?;
    let (mut rest, mut note) = (query.to_owned(), String::new());
    if named.is_empty() {
        return Ok((rest, note));
    }
    let tracked = inventory::tracked(&work.root, named.iter().map(|n| n.path.as_str()));
    let (mut there, mut missing) = (Vec::new(), Vec::new());
    for Named { word, path } in named {
        let tail = format!("/{path}");
        let mut found: Vec<&str> = (tracked.iter().map(String::as_str))
            .filter(|f| **f == *path || f.ends_with(&tail))
            .collect();
        if found.is_empty() && work.root.join(&path).is_file() {
            found.push(&path);
        }
        if let Some(first) = found.first() {
            if let Some(folder) = inventory::left_out(first) {
                note += &format!(
                    "`{first}` exists but is not in the index, because folders named `{folder}` are left out. Read it, or add `!{folder}/` to the `.gitignore` at the root to index them.\n\n"
                );
            } else {
                let more = match found.len() {
                    1 => String::new(),
                    n => format!(" and {} more of that name", n - 1),
                };
                there.push(format!("`{first}`{more}"));
            }
        } else if (inventory::language(&path).is_some_and(|l| l != "json") && path.len() > 4)
            || path.contains('/')
            || TEXTS.iter().any(|end| path.ends_with(&format!(".{end}")))
        {
            missing.push(format!("`{path}`"));
        } else {
            // It can still be a symbol, such as the method `response.json`.
            continue;
        }
        rest = without(&rest, word);
    }
    if !there.is_empty() {
        note += &format!(
            "Not in the index, but in the project: {}. Read what you need of it.\n\n",
            there.join(", ")
        );
    }
    if !missing.is_empty() {
        note += &format!(
            "No file that is indexed or tracked by Git has the name {}.\n\n",
            missing.join(" or ")
        );
    }
    if !few_words(&rest) {
        rest = query.to_owned();
    }
    Ok((rest, note))
}
