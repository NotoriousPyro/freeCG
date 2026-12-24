// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! `pom.xml`: one module, its properties and what it names.
//!
//! `file["maven"]` keeps
//! - `own`: group, artifact and version as written, or null, and the node
//! - `parent`: group, artifact, version, relative path or null, line and column
//! - `children`: the path of a module, line and column
//! - `profiles`: when each one is active: `on`, `default`, `machine` or `off`
//! - `names`: a property, its value, its node and the number of its profile or null
//! - `needs`: how, group, artifact, version, line, column and the number of its profile or null
//! - `uses`: a property that `${...}` names, line, column and the number of its profile or null

use super::Facts;
use crate::sheet::Sheet;
use crate::value::json;
use std::ops::Range;

/// Nesting beyond this is not read, so that no source can overflow the stack.
const DEPTH: usize = 64;

pub(super) fn is_pom(name: &str, source: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name == "pom.xml" {
        return true;
    }
    name.contains("pom") && source.contains("<project") && source.contains("maven.apache.org/POM/")
}

struct Element<'a> {
    name: &'a str,
    range: Range<usize>,
    /// Its own text and where that starts, for an element without others in it.
    text: &'a str,
    at: usize,
    inner: Vec<Element<'a>>,
}

impl<'a> Element<'a> {
    fn all<'e>(&'e self, name: &'e str) -> impl Iterator<Item = &'e Element<'a>> {
        self.inner.iter().filter(move |e| e.name == name)
    }

    fn get(&self, name: &str) -> Option<&Element<'a>> {
        self.inner.iter().find(|e| e.name == name)
    }

    fn value(&self, name: &str) -> Option<&'a str> {
        let text = self.get(name)?.text;
        (!text.is_empty()).then_some(text)
    }
}

/// Read elements up to the end tag of the one around them.
fn elements<'a>(
    source: &'a str,
    at: &mut usize,
    depth: usize,
    holes: &mut Vec<Range<usize>>,
) -> Vec<Element<'a>> {
    let mut out = Vec::new();
    while let Some(open) = source[*at..].find('<') {
        let start = *at + open;
        let rest = &source[start..];
        let skip = [
            ("<!--", "-->"),
            ("<![CDATA[", "]]>"),
            ("<?", "?>"),
            ("<!", ">"),
        ];
        if let Some((from, to)) = skip.iter().find(|(from, _)| rest.starts_with(from)) {
            let end = rest[from.len()..].find(to);
            *at = end.map_or(source.len(), |end| start + from.len() + end + to.len());
            if *from == "<!--" {
                holes.push(start..*at);
            }
            continue;
        }
        let Some(end) = rest.find('>') else {
            *at = source.len();
            break;
        };
        *at = start + end + 1;
        if rest.starts_with("</") {
            break;
        }
        let tag = &rest[1..end];
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next();
        let mut element = Element {
            name: name.unwrap_or_default(),
            range: start..*at,
            text: "",
            at: *at,
            inner: Vec::new(),
        };
        if !tag.ends_with('/') && depth < DEPTH {
            element.inner = elements(source, at, depth + 1, holes);
            element.range.end = *at;
            if element.inner.is_empty() {
                let end = source[..*at].rfind("</").unwrap_or(*at).max(element.at);
                let mut text = &source[element.at..end];
                // Only the text before or after a comment.
                while let Some(hole) = text.find("<!--") {
                    let (before, after) = text.split_at(hole);
                    if before.trim().is_empty() {
                        text = after.split_once("-->").map_or("", |(_, rest)| rest);
                    } else {
                        text = before;
                    }
                }
                element.at = text.as_ptr() as usize - source.as_ptr() as usize;
                element.at += text.len() - text.trim_start().len();
                element.text = text.trim();
            }
        }
        out.push(element);
    }
    out
}

/// When a profile is active in a build without options.
fn activation(profile: &Element) -> &'static str {
    let Some(when) = profile.get("activation") else {
        return "off";
    };
    let mut state = None;
    for one in &when.inner {
        let own = match one.name {
            "activeByDefault" => continue,
            "property" => property_state(one),
            // The JDK, the system, files and what later versions of Maven add.
            _ => "machine",
        };
        // All conditions have to hold.
        state = Some(match (state, own) {
            (Some("off"), _) | (_, "off") => "off",
            (Some("machine"), _) | (_, "machine") => "machine",
            _ => "on",
        });
    }
    let default = when.value("activeByDefault") == Some("true");
    match state {
        Some("on") => "on",
        _ if default => "default",
        Some("machine") => "machine",
        _ => "off",
    }
}

/// Whether a condition on a property holds if nobody sets the property.
fn property_state(condition: &Element) -> &'static str {
    const KNOWN: [&str; 14] = [
        "env.", "java.", "os.", "user.", "file.", "path.", "line.", "sun.", "maven.", "jdk.",
        "native.", "awt.", "idea.", "m2e.",
    ];
    let Some(name) = condition.value("name") else {
        return "machine";
    };
    let plain = name.trim_start_matches('!');
    if plain.contains("${") || KNOWN.iter().any(|known| plain.starts_with(known)) {
        return "machine";
    }
    let unlike = match condition.value("value") {
        Some(value) => value.starts_with('!'),
        None => name.starts_with('!'),
    };
    if unlike {
        "on"
    } else {
        "off"
    }
}

struct Reader<'r, 's, 'a> {
    sheet: &'r mut Sheet<'s>,
    facts: &'r mut Facts,
    own: Option<&'a str>,
    module: usize,
}

impl Reader<'_, '_, '_> {
    /// The place of the artifact, which is the line that names the target.
    fn need(&mut self, how: &str, one: &Element, profile: Option<usize>) {
        let Some(artifact) = one.get("artifactId") else {
            return;
        };
        let (line, column) = self.sheet.place(artifact.at);
        let group = one.value("groupId");
        let group = group.or(how
            .starts_with("plugin")
            .then_some("org.apache.maven.plugins"));
        let row = json!([
            how,
            group,
            artifact.text,
            one.value("version"),
            line,
            column,
            profile
        ]);
        self.facts.add("needs", row);
    }

    /// What a project and a profile can both have.
    fn base(&mut self, base: &Element, profile: Option<usize>) {
        for module in base.all("modules").flat_map(|m| m.all("module")) {
            let (line, column) = self.sheet.place(module.at);
            self.facts
                .add("children", json!([module.text, line, column]));
        }
        for one in base.all("properties").flat_map(|p| &p.inner) {
            let own = self.own.unwrap_or_default();
            let name = format!("{own}::{}", one.name);
            let node =
                (self.sheet).declare(self.module, "property", one.name, &name, one.range.clone());
            self.sheet
                .signature(node, &format!("{} = {}", one.name, one.text));
            let node = self.facts.node(node);
            self.facts
                .add("names", json!([one.name, one.text, node, profile]));
        }
        for one in base.all("dependencies").flat_map(|d| d.all("dependency")) {
            self.need("dependency", one, profile);
        }
        let managed = base
            .all("dependencyManagement")
            .flat_map(|m| m.all("dependencies"));
        for one in managed.flat_map(|d| d.all("dependency")) {
            let bom = one.value("scope") == Some("import");
            self.need(if bom { "bom" } else { "managed" }, one, profile);
        }
        for build in base.all("build") {
            let managed = build.all("pluginManagement").map(|m| (m, "pluginManaged"));
            for (from, how) in std::iter::once((build, "plugin")).chain(managed) {
                for one in from.all("plugins").flat_map(|p| p.all("plugin")) {
                    self.need(how, one, profile);
                    for inner in one.all("dependencies").flat_map(|d| d.all("dependency")) {
                        self.need("dependency", inner, profile);
                    }
                }
            }
            for one in build.all("extensions").flat_map(|e| e.all("extension")) {
                self.need("dependency", one, profile);
            }
        }
        for one in base.all("reporting").flat_map(|r| r.all("plugins")) {
            for one in one.all("plugin") {
                self.need("plugin", one, profile);
            }
        }
    }
}

pub(super) fn read(sheet: &mut Sheet, facts: &mut Facts) {
    let source = sheet.source;
    let mut holes = Vec::new();
    let mut at = 0;
    let mut roots = Vec::new();
    while at < source.len() {
        let before = at;
        roots.extend(elements(source, &mut at, 0, &mut holes));
        if at == before {
            break;
        }
    }
    let Some(project) = roots.iter().find(|e| e.name == "project") else {
        return;
    };
    let Some(artifact) = project.value("artifactId") else {
        return;
    };
    let parent = project.get("parent");
    let group = project.value("groupId");
    let known = group.or_else(|| parent?.value("groupId"));
    let qualified = known.map_or(artifact.to_owned(), |g| format!("{g}:{artifact}"));
    let module = sheet.declare(0, "module", artifact, &qualified, project.range.clone());
    let packaging = project.value("packaging").unwrap_or("jar");
    let version = project.value("version");
    let shown = version.or_else(|| parent?.value("version"));
    let text = [&*qualified, packaging, shown.unwrap_or_default()].join(":");
    sheet.signature(module, text.trim_end_matches(':'));
    if let Some(about) = project.value("description") {
        sheet.doc(module, about);
    }
    let node = facts.node(module);
    facts.add("own", json!([group, artifact, version, node]));
    if let Some(parent) = parent {
        let artifact = parent.get("artifactId");
        let (line, column) = sheet.place(artifact.unwrap_or(parent).at);
        let path = parent.get("relativePath").map(|p| p.text);
        let artifact = artifact.map(|a| a.text);
        let (group, version) = (parent.value("groupId"), parent.value("version"));
        let row = json!([group, artifact, version, path, line, column]);
        facts.add("parent", row);
    }
    let mut reader = Reader {
        sheet,
        facts,
        own: Some(&qualified),
        module,
    };
    reader.base(project, None);
    let mut profiles = Vec::new();
    for profile in project.all("profiles").flat_map(|p| p.all("profile")) {
        reader.base(profile, Some(profiles.len()));
        reader.facts.add("profiles", activation(profile).into());
        profiles.push(&profile.range);
    }
    // Only names that Maven could know. Those of `env` and of the project have no node.
    let mut hole = holes.iter().peekable();
    let mut from = project.range.start;
    while let Some(found) = source[from..project.range.end].find("${") {
        let start = from + found + 2;
        from = start;
        while hole.next_if(|h| h.end <= start).is_some() {}
        if hole.peek().is_some_and(|h| h.contains(&start)) {
            continue;
        }
        let name = source[start..project.range.end]
            .split(['}', '<', '\n'])
            .next();
        let name = name.unwrap_or_default();
        if !name.is_empty() && source[start + name.len()..].starts_with('}') {
            let (line, column) = sheet.place(start - 2);
            let profile = profiles.iter().position(|p| p.contains(&start));
            facts.add("uses", json!([name, line, column, profile]));
        }
    }
}
