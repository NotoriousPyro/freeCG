//! Solidity imports, inheritance and calls. Resolve explicit relative paths
//! against this snapshot before considering the reference basename heuristic.
//! The fuzzy (case-insensitive) fallback is not ported.

use super::{identifier, nodes, ranking, Files, Hit, Names};
use serde_json::Value;

/// Matches `AMBIGUOUS_NAME_CEILING` in src/resolution/name-matcher.ts.
const CEILING: usize = 500;

fn pool<'n, 'a>(names: &'n Names<'a>, name: &str) -> &'n [&'a Value] {
    names.get(name).map_or(&[][..], Vec::as_slice)
}

fn hit<'a>(node: &'a Value, strategy: &'static str, confidence: f64) -> Option<Hit<'a>> {
    Some(Hit {
        node,
        strategy,
        confidence,
    })
}

fn directory(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// The same file first, otherwise the original order.
fn call_site_first<'a>(path: &str, mut list: Vec<&'a Value>) -> Vec<&'a Value> {
    list.sort_by_key(|n| n["filePath"] != path);
    list
}

fn imported_file<'a>(names: &Names<'a>, path: &str, spec: &str) -> Option<Hit<'a>> {
    let candidates: Vec<_> = pool(names, spec.rsplit('/').next()?)
        .iter()
        .copied()
        .filter(|n| n["kind"] == "file")
        .collect();
    if let Some(&node) = candidates
        .iter()
        .find(|n| n["qualifiedName"] == spec || n["filePath"] == spec)
    {
        return hit(node, "file-path", 0.95);
    }
    let ends = |v: &Value| v.as_str().is_some_and(|s| s.ends_with(spec));
    let mut suffixed: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|n| ends(&n["qualifiedName"]) || ends(&n["filePath"]))
        .collect();
    if suffixed.is_empty() {
        return match candidates[..] {
            [only] => hit(only, "file-path", 0.7),
            _ => None,
        };
    }
    let same = |n: &&Value| n["filePath"].as_str().map(directory) == Some(directory(path));
    if suffixed.iter().any(same) {
        suffixed.retain(same);
    }
    // `min_by_key` keeps the first of equal scores.
    let node = suffixed
        .into_iter()
        .min_by_key(|n| -ranking::proximity(path, n["filePath"].as_str().unwrap_or_default()))?;
    hit(node, "file-path", 0.85)
}

fn words(text: &str) -> Vec<String> {
    let chars: Vec<_> = text.chars().collect();
    let mut spaced = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let previous = i.checked_sub(1).map(|p| chars[p]);
        let boundary = c.is_ascii_uppercase()
            && previous.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_uppercase()
                        && chars.get(i + 1).is_some_and(char::is_ascii_lowercase)
            });
        if boundary {
            spaced.push(' ');
        }
        spaced.push(c);
    }
    spaced
        .split(|c: char| c.is_whitespace() || "._:/\\".contains(c))
        .filter(|w| w.len() > 1)
        .map(str::to_lowercase)
        .collect()
}

/// `Library.f()`, `token.transfer()` and other `receiver.member` calls.
fn receiver_call<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    receiver: &str,
    member: &str,
) -> Option<Hit<'a>> {
    let mut capitalized = receiver.to_owned();
    capitalized[..1].make_ascii_uppercase();
    let direct = (receiver, "qualified-name", 0.85);
    let by_case =
        (capitalized != receiver).then_some((capitalized.as_str(), "instance-method", 0.8));
    for (name, strategy, confidence) in std::iter::once(direct).chain(by_case) {
        for owner in call_site_first(path, pool(names, name).to_vec()) {
            if !matches!(
                owner["kind"].as_str(),
                Some("class" | "struct" | "interface")
            ) {
                continue;
            }
            let Some(file) = owner["filePath"].as_str().and_then(|p| files.get(p)) else {
                continue;
            };
            if let Some(node) = nodes(file).find(|n| {
                n["kind"] == "method"
                    && n["name"] == member
                    && n["qualifiedName"].as_str().is_some_and(|q| {
                        q.rsplit_once("::").is_some_and(|(owner, _)| owner == name)
                    })
            }) {
                return hit(node, strategy, confidence);
            }
        }
    }

    let all = pool(names, member);
    if all.len() > CEILING {
        return None;
    }
    let methods: Vec<_> = all
        .iter()
        .copied()
        .filter(|n| n["kind"] == "method")
        .collect();
    if let [only] = methods[..] {
        return hit(only, "instance-method", 0.7);
    }
    let receiver = words(receiver);
    let mut best = None;
    let mut best_score = 1;
    for node in call_site_first(path, methods) {
        let owner = words(node["qualifiedName"].as_str()?);
        // One point is for the matching language; a receiver word must add more.
        let score = 1 + receiver.iter().filter(|w| owner.contains(w)).count();
        if score > best_score {
            best_score = score;
            best = Some(node);
        }
    }
    hit(best?, "instance-method", 0.65)
}

/// `names` holds Solidity declarations only, including file nodes.
pub(super) fn resolve<'a>(
    files: &'a Files,
    names: &Names<'a>,
    path: &str,
    file: &'a Value,
    site: &Value,
) -> Option<Hit<'a>> {
    let name = site["referenceName"].as_str()?;
    match site["referenceKind"].as_str()? {
        "imports" if name.starts_with("./") || name.starts_with("../") => {
            let target = super::script_module(files, path, name, "solidity")?;
            let node = super::unique(
                nodes(target).filter(|n| n["kind"] == "file" && n["language"] == "solidity"),
            )?;
            hit(node, "file-path", 0.7)
        }
        "imports" => imported_file(names, path, name).or_else(|| {
            let node = nodes(file).find(|n| n["kind"] == "import" && n["name"] == name)?;
            Some(Hit::qualified(node))
        }),
        kind @ ("calls" | "extends" | "implements" | "references" | "instantiates") => {
            if let Some((receiver, member)) = name.split_once('.') {
                if kind != "calls" || !identifier(receiver) || !identifier(member) {
                    return None;
                }
                return receiver_call(files, names, path, receiver, member);
            }
            let (node, confidence) = ranking::choose(path, "solidity", site, pool(names, name))?;
            hit(node, "exact-match", confidence)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(path: &str, kind: &str, qualified: &str) -> Value {
        let name = qualified.rsplit("::").next().unwrap();
        json!({"id":format!("{path}#{qualified}"), "kind":kind, "name":name,
               "qualifiedName":qualified, "filePath":path, "language":"solidity"})
    }

    fn file(path: &str, declarations: &[(&str, &str)]) -> (String, Value) {
        let mut list = vec![node(path, "file", path)];
        list[0]["name"] = path.rsplit('/').next().unwrap().into();
        list.extend(declarations.iter().map(|(k, q)| node(path, k, q)));
        (path.into(), json!({ "nodes": list }))
    }

    fn target(files: &Files, kind: &str, name: &str) -> Option<(String, f64)> {
        let mut names = Names::new();
        for n in files.values().flat_map(nodes) {
            if n["kind"] != "import" {
                names
                    .entry(n["name"].as_str().unwrap())
                    .or_default()
                    .push(n);
            }
        }
        let path = "src/Vault.sol";
        let site = json!({"referenceKind":kind, "referenceName":name, "line":1});
        resolve(files, &names, path, &files[path], &site)
            .map(|h| (h.node["id"].as_str().unwrap().to_owned(), h.confidence))
    }

    fn vault() -> (String, Value) {
        file(
            "src/Vault.sol",
            &[
                ("class", "Vault"),
                ("method", "Vault::deposit"),
                ("method", "Vault::check"),
                ("import", "./Token.sol"),
            ],
        )
    }

    fn token(path: &str) -> (String, Value) {
        file(path, &[("class", "Token"), ("method", "Token::transfer")])
    }

    fn found(id: &str, confidence: f64) -> Option<(String, f64)> {
        Some((id.into(), confidence))
    }

    #[test]
    fn imports_match_files_then_the_import_statement() {
        let mut files = Files::from([vault(), token("src/Token.sol")]);
        let whole = "src/Token.sol#src/Token.sol";
        assert_eq!(
            target(&files, "imports", "src/Token.sol"),
            found(whole, 0.95)
        );
        assert_eq!(target(&files, "imports", "./Token.sol"), found(whole, 0.7));
        assert_eq!(target(&files, "imports", "@oz/Missing.sol"), None);
        files.extend([token("lib/Token.sol")]);
        assert_eq!(target(&files, "imports", "./Token.sol"), found(whole, 0.7));
        files.remove("src/Token.sol");
        assert_eq!(target(&files, "imports", "./Token.sol"), None);
        files.extend([token("src/Token.sol")]);
        assert_eq!(target(&files, "imports", "Token.sol"), found(whole, 0.85));
    }

    #[test]
    fn inheritance_and_bare_calls_use_exact_names() {
        let mut files = Files::from([vault(), token("src/Token.sol")]);
        let base = "src/Token.sol#Token";
        assert_eq!(target(&files, "extends", "Token"), found(base, 0.9));
        assert_eq!(
            target(&files, "calls", "check"),
            found("src/Vault.sol#Vault::check", 0.9)
        );
        assert_eq!(target(&files, "extends", "Missing"), None);
        files.extend([token("lib/Token.sol")]);
        assert_eq!(target(&files, "extends", "Token"), found(base, 0.4));
    }

    #[test]
    fn receiver_calls_need_a_class_or_a_unique_method() {
        let mut files = Files::from([vault(), token("src/Token.sol")]);
        let id = "src/Token.sol#Token::transfer";
        assert_eq!(target(&files, "calls", "Token.transfer"), found(id, 0.85));
        assert_eq!(target(&files, "calls", "token.transfer"), found(id, 0.8));
        assert_eq!(target(&files, "calls", "asset.transfer"), found(id, 0.7));
        files.extend([file(
            "src/Coin.sol",
            &[("class", "Coin"), ("method", "Coin::transfer")],
        )]);
        assert_eq!(target(&files, "calls", "asset.transfer"), None);
        assert_eq!(
            target(&files, "calls", "myCoin.transfer"),
            found("src/Coin.sol#Coin::transfer", 0.65)
        );
    }
}
