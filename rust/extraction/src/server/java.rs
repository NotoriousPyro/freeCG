// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Spring mappings, configuration keys and the bindings that read them.
use super::{join, prefix, re, units, Found, Source, Spec};
use crate::value::json;

const TYPE: &str = r"\s*(?:@[\w.]+(?:\([^)]*\))?\s*)*(?:(?:public|private|protected|static|final|abstract|open|data|sealed|internal)\s+)*(?:class|interface|record|object)\b";

/// The first string that names a path. The reference takes any string, so
/// `@PostMapping(consumes = "text/csv")` becomes the route `/text/csv` there.
fn mapping(args: &str) -> &str {
    re!(r#"(?:\b(\w+)\s*=\s*)?[\[{(]?\s*["']([^"']*)["']"#)
        .captures_iter(args)
        .find(|c| {
            c.get(1)
                .is_none_or(|k| matches!(k.as_str(), "value" | "path"))
        })
        .map_or("", |c| c.get(2).unwrap().as_str())
}

pub(super) fn extract(src: &Source<'_>, language: &str, out: &mut Found) {
    let text = src.text.as_str();
    let class_level = |end: usize| {
        static HEAD: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| super::js(&format!("^{TYPE}")));
        HEAD.is_match(&text[end..])
    };
    let requests: Vec<_> = re!(r"@RequestMapping\b\s*(\([^)]*\))?")
        .captures_iter(text)
        .map(|c| {
            let all = c.get(0).unwrap();
            let args = c.get(1).map_or("", |m| m.as_str());
            (all.start(), all.as_str(), args, class_level(all.end()))
        })
        .collect();
    let prefixes: Vec<_> = requests
        .iter()
        .filter(|r| r.3)
        .map(|r| (r.0, mapping(r.2).to_owned()))
        .collect();
    let verbs = re!(r"@(Get|Post|Put|Patch|Delete)Mapping\b\s*(\([^)]*\))?")
        .captures_iter(text)
        .map(|c| {
            let all = c.get(0).unwrap();
            let args = c.get(2).map_or("", |m| m.as_str());
            (all.start(), all.as_str(), args, c[1].to_uppercase(), true)
        });
    let generic = requests.iter().filter(|r| !r.3).map(|r| {
        let verb = re!(r"method\s*=\s*[\[{]?\s*(?:RequestMethod\.)?(\w+)")
            .captures(r.2)
            .map_or("ANY".into(), |c| c[1].to_uppercase());
        (r.0, r.1, r.2, verb, false)
    });
    for (at, all, args, verb, bare) in verbs.chain(generic) {
        // The annotation is part of the method, so its position names the
        // handler. The reference scans ahead for the next public method.
        let handler = src.scope(at, &["method", "function"]);
        if handler.is_none() && !bare {
            continue;
        }
        let path = join(prefix(src, &prefixes, at), mapping(args));
        let line = src.line(at);
        let id = out.route(src, language, (&verb, &path), line, units(all));
        if let Some(name) = handler.and_then(|n| n["name"].as_str()) {
            let hint = json!({"handler": handler.map(|n| &n["id"])});
            out.site("spring", &id, ("references", name), line, hint);
        }
    }
    let values = re!(r#"@Value\s*\(\s*["']\$\{([^}:]+)(?::[^}]*)?\}["']\s*\)"#);
    let trees = re!(r#"@ConfigurationProperties\s*\(\s*(?:prefix\s*=\s*)?["']([^"']+)["']"#);
    for (pattern, prefix, annotation) in [
        (values, "spring-value", "@Value"),
        (trees, "spring-cp", "@ConfigurationProperties"),
    ] {
        for found in pattern.captures_iter(text) {
            let key = found[1].trim();
            if key.is_empty() {
                continue;
            }
            let line = src.line(found.get(0).unwrap().start());
            let id = out.node(
                src,
                Spec {
                    prefix,
                    parts: &[src.path, &line.to_string(), key],
                    kind: "constant",
                    name: key,
                    qualified: &format!("{}::{annotation}:{key}", src.path),
                    line,
                    end: units(&found[0]),
                    language,
                },
            );
            out.sign(&id, format!("{annotation}(\"{key}\")"));
            let tree = prefix == "spring-cp";
            let name = format!("{key}{}", if tree { ":prefix" } else { "" });
            let hint = json!({"key": key, "tree": tree});
            out.site("spring", &id, ("references", &name), line, hint);
        }
    }
}

fn yaml(text: &str) -> Vec<(String, usize, usize)> {
    let mut stack: Vec<(usize, &str)> = Vec::new();
    let mut keys = Vec::new();
    for (i, raw) in text.split('\n').enumerate() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed == "---"
            || trimmed.starts_with("- ")
        {
            continue;
        }
        let indent = raw.len() - raw.trim_start_matches(['\t', ' ']).len();
        let (mut quote, mut previous, mut colon) = (None, ' ', None);
        for (at, c) in raw.char_indices() {
            match quote {
                Some(q) if c == q && previous != '\\' => quote = None,
                Some(_) => {}
                None if matches!(c, '"' | '\'') => quote = Some(c),
                None if c == ':' => {
                    colon = Some(at);
                    break;
                }
                None => {}
            }
            previous = c;
        }
        let Some(colon) = colon.filter(|&c| c >= indent) else {
            continue;
        };
        let key = raw[indent..colon].trim();
        if key.is_empty() {
            continue;
        }
        let value = raw[colon + 1..].trim();
        while stack.last().is_some_and(|(depth, _)| *depth >= indent) {
            stack.pop();
        }
        if value.is_empty() || value.starts_with('#') {
            stack.push((indent, key));
            continue;
        }
        let mut dotted: Vec<_> = stack.iter().map(|(_, k)| *k).collect();
        dotted.push(key);
        let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
        let value = value.strip_suffix(['"', '\'']).unwrap_or(value);
        keys.push((dotted.join("."), i + 1, units(value)));
    }
    keys
}

fn properties(text: &str) -> Vec<(String, usize, usize)> {
    let mut keys = Vec::new();
    for (i, raw) in text.split('\n').enumerate() {
        if raw.trim().is_empty() || raw.trim().starts_with(['#', '!']) {
            continue;
        }
        let mut escaped = false;
        let Some(at) = raw.find(|c| {
            let hit = !escaped && matches!(c, '=' | ':');
            escaped = !escaped && c == '\\';
            hit
        }) else {
            continue;
        };
        let key = raw[..at].trim();
        if !key.is_empty() {
            keys.push((key.to_owned(), i + 1, units(raw[at + 1..].trim())));
        }
    }
    keys
}

/// Only the key is stored, never the value: these files hold credentials.
pub(super) fn config(src: &Source<'_>, out: &mut Found) {
    let base = src.path.rsplit('/').next().unwrap_or_default();
    if !re!(r"(?i)^(application|bootstrap)(-[\w.-]+)?\.(yml|yaml|properties)$").is_match(base) {
        return;
    }
    let flat = base.to_ascii_lowercase().ends_with(".properties");
    let (language, keys) = if flat {
        ("properties", properties(src.raw))
    } else {
        ("yaml", yaml(src.raw))
    };
    let top = |name: &str| keys.iter().any(|(k, ..)| k.split('.').next() == Some(name));
    let resources = re!(r"(?:^|/)src/[^/]+/resources/").is_match(src.path);
    if top("quarkus") || top("micronaut") || !(resources || top("spring")) {
        return;
    }
    for (key, line, end) in &keys {
        let id = out.node(
            src,
            Spec {
                prefix: "spring-config",
                parts: &[src.path, &line.to_string(), key],
                kind: "constant",
                name: key.rsplit('.').next().unwrap_or(key),
                qualified: key,
                line: *line,
                end: *end,
                language,
            },
        );
        out.sign(&id, key.clone());
    }
    if !keys.is_empty() {
        out.frameworks.insert("spring");
    }
}
