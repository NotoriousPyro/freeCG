// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Match whole Objective-C selectors including each argument label.
use super::{file_path_hit, ranking, unique, Hit, Names};
use serde_json::Value;

pub(super) fn resolve<'a>(names: &Names<'a>, path: &str, site: &Value) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    let kind = site["referenceKind"].as_str()?;
    if kind == "imports" {
        return file_path_hit(names, path, name);
    }
    if let ("calls", Some((receiver, selector))) = (kind, name.rsplit_once('.')) {
        let candidates = names.get(selector)?;
        let methods = candidates.iter().copied().filter(|n| n["kind"] == "method");
        let mut owner = receiver.to_owned();
        if let Some(first) = owner.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        let qualified = format!("{owner}::{selector}");
        let matches = methods.clone().filter(|n| n["qualifiedName"] == qualified);
        if let Some(node) = unique(matches) {
            return Some(if receiver == owner {
                Hit {
                    node,
                    strategy: "qualified-name",
                    confidence: 0.85,
                }
            } else {
                Hit {
                    node,
                    strategy: "instance-method",
                    confidence: 0.8,
                }
            });
        }
        return Some(Hit {
            node: unique(methods)?,
            strategy: "instance-method",
            confidence: 0.7,
        });
    }
    let (node, confidence) = ranking::choose(path, "objc", site, names.get(name)?)?;
    Some(Hit {
        node,
        confidence,
        strategy: "exact-match",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn selectors_require_all_labels_and_ambiguous_receivers_stay_unresolved() {
        let brush = json!({"kind":"method","qualifiedName":"Brush::set:amount:"});
        let pen = json!({"kind":"method","qualifiedName":"Pen::set:amount:"});
        let index = Names::from([("set:amount:", vec![&brush, &pen])]);
        let lookup = |name: &str| {
            resolve(
                &index,
                "App.mm",
                &json!({"referenceName":name,"referenceKind":"calls"}),
            )
            .map(|h| h.node)
        };
        assert_eq!(lookup("brush.set:amount:"), Some(&brush));
        assert_eq!(lookup("pen.set:amount:"), Some(&pen));
        assert_eq!(lookup("brush.set:"), None);
        assert_eq!(lookup("tool.set:amount:"), None);
    }
}
