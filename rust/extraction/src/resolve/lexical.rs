//! Same-file lexical calls in component scripts, R, Lua and Scala.
use super::{identifier, nodes, unique, Hit, Names};
use serde_json::Value;

pub(super) fn resolve<'a>(
    names: &Names<'a>,
    path: &str,
    file: &Value,
    site: &Value,
) -> Option<Hit<'a>> {
    if site["referenceKind"] != "calls" || site["parameterCall"] == true {
        return None;
    }
    let name = site["referenceName"].as_str().filter(|n| identifier(n))?;
    let source = nodes(file).find(|n| n["id"] == site["fromNodeId"])?;
    let pool = names.get(name)?;
    if pool.len() > 500 {
        return None;
    }
    let mut scope = source["qualifiedName"].as_str()?;
    if matches!(source["kind"].as_str(), Some("file" | "component")) {
        scope = "";
    }
    loop {
        // Parameters shadow sibling and outer declarations. Decline
        // complicated signatures rather than guessing the callee.
        if !scope.is_empty()
            && nodes(file).any(|n| {
                n["qualifiedName"] == scope
                    && n["signature"].as_str().is_some_and(|s| {
                        s.split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|part| part == name)
                    })
            })
        {
            return None;
        }
        let qualified = if scope.is_empty() {
            name.to_owned()
        } else {
            format!("{scope}::{name}")
        };
        let mut matches = pool
            .iter()
            .copied()
            .filter(|n| n["filePath"] == path && n["qualifiedName"] == qualified)
            .peekable();
        if matches.peek().is_some() {
            let node = unique(matches)?;
            if !matches!(node["kind"].as_str(), Some("function" | "method")) {
                return None;
            }
            if node["language"] == "lua" && node["startLine"].as_u64()? > site["line"].as_u64()? {
                return None;
            }
            return Some(Hit {
                node,
                strategy: "exact-match",
                confidence: if pool.len() == 1 {
                    0.9
                } else if super::ranking::proximity(path, path) >= 30 {
                    0.7
                } else {
                    0.4
                },
            });
        }
        if scope.is_empty() {
            return None;
        }
        scope = scope.rsplit_once("::").map_or("", |(parent, _)| parent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lua_requires_an_earlier_unshadowed_local() {
        let target = json!({"filePath":"a.lua","qualifiedName":"f","language":"lua","kind":"function","startLine":3});
        let mut file = json!({"nodes":[{"id":"a","qualifiedName":"run","signature":"run(x)"}]});
        let mut site =
            json!({"fromNodeId":"a","referenceName":"f","referenceKind":"calls","line":2});
        let names = Names::from([("f", vec![&target])]);
        assert!(resolve(&names, "a.lua", &file, &site).is_none());
        site["line"] = json!(4);
        assert!(resolve(&names, "a.lua", &file, &site).is_some());
        assert!(resolve(&names, "b.lua", &file, &site).is_none());
        file["nodes"][0]["signature"] = json!("run(f)");
        assert!(resolve(&names, "a.lua", &file, &site).is_none());
    }
}
