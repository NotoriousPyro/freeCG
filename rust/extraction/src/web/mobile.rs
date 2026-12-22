// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Native modules and views that JavaScript reaches by name: the React Native
//! bridge, TurboModules, Expo modules and Fabric or legacy view managers.
use super::{id, node, Place, Text};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::{collections::BTreeSet, sync::LazyLock};

fn pattern(source: &str) -> Regex {
    Regex::new(&source.replace(r"\b", r"(?-u:\b)")).unwrap()
}

static EXPORT_MODULE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bRCT_EXPORT_MODULE\s*\(\s*([A-Za-z_]\w*)?\s*\)"));
static IMPLEMENTATION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"@implementation\s+([A-Za-z_]\w*)"));
static EXPORT_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\bRCT_(?:EXPORT_METHOD\s*\(|REMAP_METHOD\s*\(\s*([A-Za-z_]\w*)\s*,)\s*([A-Za-z_]\w*)")
});
static VIEW_PROPERTY: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bRCT_(?:EXPORT|CUSTOM|REMAP)_VIEW_PROPERTY\s*\(\s*([A-Za-z_]\w*)"));
static GET_NAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"\bgetName\s*\([^)]*\)\s*(?::\s*String)?\s*(?:=\s*|\{[^}]*return\s*)"([^"]+)""#)
});
static JVM_MODULE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bclass\s+([A-Za-z_]\w*)\b[^{]*ReactContextBaseJavaModule"));
static REACT_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"@ReactMethod\b[^{]*?(?:\bfun\s+|\bvoid\s+|\bpublic\s+\w[\w<>\[\]]*\s+)([A-Za-z_]\w*)\s*\(",
    )
});
static JVM_CLASS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bclass\s+([A-Za-z_]\w*)\b"));
static REACT_PROP: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"@ReactProp\s*\(\s*(?:name\s*=\s*)?"([^"]+)""#));
static EXPO_CLASS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bclass\s+([A-Za-z_]\w*)\s*:\s*Module\b"));
static EXPO_NAME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"\bName\s*\(\s*["']([A-Za-z_]\w*)["']"#));
static EXPO_DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"\b(Function|AsyncFunction|Property|Constants)\s*(?:<[^(]*>)?\s*\(\s*["']([A-Za-z_]\w*)["']"#,
    )
});
static CODEGEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"\bcodegenNativeComponent\s*(?:<[^>]+>)?\s*\(\s*['"]([A-Za-z_]\w*)['"]"#)
});
static PROPS: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bexport\s+interface\s+NativeProps\b[^{]*\{"));
static PROP: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)^\s*([A-Za-z_]\w*)\??\s*:"));
static SPEC: LazyLock<Regex> = LazyLock::new(|| pattern(r"\bexport\s+interface\s+Spec\b[^{]*\{"));
static SPEC_METHOD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)^\s*([A-Za-z_]\w*)\s*\("));
/// `x = <native module>` and `export default <native module>`.
static MODULE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r#"\b(?:(?:const|let|var)\s+([\w$]+)\s*(?::[^=;]+)?=|export\s+default)\s*(?:NativeModules\.([\w$]+)|(?:TurboModuleRegistry\.(?:getEnforcing|get)|requireNativeModule|requireOptionalNativeModule)\s*(?:<[^>]*>)?\s*\(\s*['"]([^'"]+)['"]\s*\))"#,
    )
});
static DESTRUCTURED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b(?:const|let|var)\s+\{([^}]*)\}\s*=\s*NativeModules\s*(?:[;\n]|$)")
});
static DIRECT: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bNativeModules\s*\.\s*([\w$]+)\s*\.\s*([\w$]+)\s*\("));
static DEFAULT_NAME: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bexport\s+default\s+([\w$]+)\s*(?:[;\n]|$)"));

/// Members that every event emitter inherits.
const EMITTER: [&str; 6] = [
    "addListener",
    "removeListeners",
    "remove",
    "invalidate",
    "startObserving",
    "stopObserving",
];

struct File<'a, 't> {
    path: &'a str,
    language: &'a str,
    text: &'a Text<'t>,
}

impl File<'_, '_> {
    /// An exported node at an offset with its two columns. `parts` follow the path in its id, then the line if `lined`.
    fn push(
        &self,
        out: &mut Vec<Value>,
        (at, column, end): (usize, usize, usize),
        id_parts: (&str, &[&str], bool),
        names: (&str, &str, &str),
        docstring: String,
        signature: Option<String>,
    ) {
        let line = self.text.line(at);
        let (prefix, parts, lined) = id_parts;
        let (kind, name, qualified) = names;
        let place = Place {
            path: self.path,
            language: self.language,
            line,
            column,
            end,
        };
        let row = line.to_string();
        let mut key = vec![self.path];
        key.extend(parts);
        if lined {
            key.push(&row);
        }
        let mut item = node(&place, id(prefix, &key), kind, name, qualified);
        item["isExported"] = true.into();
        item["docstring"] = docstring.into();
        if let Some(signature) = signature {
            item["signature"] = signature.into();
        }
        out.push(item);
    }

    fn component(
        &self,
        out: &mut Vec<Value>,
        (at, column, width): (usize, usize, usize),
        name: &str,
        docstring: String,
        signature: String,
    ) {
        let id = ("fabric-component", &[name][..], true);
        self.push(
            out,
            (at, column, column + width),
            id,
            ("component", name, name),
            docstring,
            Some(signature),
        );
    }

    fn property(
        &self,
        out: &mut Vec<Value>,
        at: usize,
        owner: &str,
        name: &str,
        docstring: String,
    ) {
        let id = ("fabric-prop", &[name][..], true);
        let qualified = format!("{owner}.{name}");
        self.push(
            out,
            (at, 0, name.len()),
            id,
            ("property", name, &qualified),
            docstring,
            None,
        );
    }

    fn first(&self, pattern: &'static Regex) -> Option<(usize, &str)> {
        let m = self.text.find(pattern).next()?;
        Some((m.get(0)?.start(), m.get(1).map_or("", |n| n.as_str())))
    }
}

/// The JavaScript name of a view manager class.
fn view(class: &str) -> Option<&str> {
    let name = class.strip_suffix("Manager")?;
    let name = name.strip_suffix("View").unwrap_or(name);
    Some(name.strip_prefix("RCT").unwrap_or(name)).filter(|n| !n.is_empty())
}

pub(super) fn script(data: &mut Value, path: &str, text: &Text<'_>, out: &mut Vec<Value>) {
    let language = if path.ends_with(".tsx") {
        "tsx"
    } else {
        "typescript"
    };
    let file = File {
        path,
        language,
        text,
    };
    if matches!(path.rsplit('.').next(), Some("ts" | "tsx")) {
        let before = out.len();
        for m in text.find(&CODEGEN) {
            let (at, name) = (m.get(0).unwrap().start(), &m[1]);
            file.component(
                out,
                (at, text.column(at), "codegenNativeComponent".len()),
                name,
                format!("Fabric/Codegen native component '{name}'"),
                format!("codegenNativeComponent<NativeProps>('{name}')"),
            );
        }
        if let Some(open) = text
            .find(&PROPS)
            .next()
            .map(|m| m.get(0).unwrap().end() - 1)
            .filter(|_| out.len() > before)
        {
            let close = text.close(open).unwrap_or(open);
            for m in PROP.captures_iter(&text.safe[open + 1..close]) {
                let name = m.get(1).unwrap();
                let at = open + 1 + name.start();
                // The reference leaves out properties whose type is a function.
                let after = text.safe[open + 1 + m.get(0).unwrap().end()..close].trim_start();
                if text.code(at) && text.level(open + 1, at) && !after.starts_with('(') {
                    let name = name.as_str();
                    file.property(
                        out,
                        at,
                        "NativeProps",
                        name,
                        format!("Fabric NativeProps prop '{name}'"),
                    );
                }
            }
        }
    }
    let calls: Vec<_> = text
        .find(&DIRECT)
        .map(|m| (m.get(0).unwrap().start(), m))
        .map(|(at, m)| json!([text.line(at), text.column(at), &m[1], &m[2]]))
        .collect();
    if !calls.is_empty() {
        data["nativeCalls"] = calls.into();
    }
    // Which native module each local name stands for.
    let mut modules = Map::new();
    let mut exported = None;
    for m in text.find(&MODULE) {
        let module = m.get(2).or(m.get(3)).unwrap().as_str();
        match m.get(1) {
            Some(local) => {
                modules.insert(local.as_str().into(), module.into());
            }
            None => exported = Some(Value::from(module)),
        }
    }
    for m in text.find(&DESTRUCTURED) {
        for item in m[1].split(',') {
            let (module, local) = item.split_once(':').unwrap_or((item, item));
            if super::identifier(module.trim()) && super::identifier(local.trim()) {
                modules.insert(local.trim().into(), module.trim().into());
            }
        }
    }
    if exported.is_none() {
        exported = file
            .first(&DEFAULT_NAME)
            .and_then(|(_, name)| modules.get(name).cloned());
    }
    if let Some(module) = exported {
        data["nativeDefault"] = module;
    }
    if !modules.is_empty() {
        data["nativeModules"] = modules.into();
    }
    if let Some(open) = text.find(&SPEC).next().map(|m| m.get(0).unwrap().end() - 1) {
        let close = text.close(open).unwrap_or(open);
        let methods: BTreeSet<_> = SPEC_METHOD
            .captures_iter(&text.safe[open + 1..close])
            .map(|m| m.get(1).unwrap())
            .filter(|m| text.level(open + 1, open + 1 + m.start()))
            .map(|m| m.as_str())
            .collect();
        if data["nativeDefault"].is_string() {
            data["nativeSpec"] = json!(methods);
        }
    }
}

/// Exports by JavaScript name. The first declaration of a name wins.
struct Exports(Map<String, Value>);

impl Exports {
    fn add(&mut self, name: &str, id: &Value) {
        if !EMITTER.contains(&name) && !self.0.contains_key(name) {
            self.0.insert(name.into(), id.clone());
        }
    }
}

pub(super) fn native(
    data: &mut Value,
    path: &str,
    language: &str,
    source: &str,
    out: &mut Vec<Value>,
) {
    let markers: &[&str] = match language {
        "objc" => &["RCT_EXPORT_", "RCT_CUSTOM_VIEW_PROPERTY", "RCT_REMAP_"],
        "swift" => &["Module"],
        _ => &["@React", "ReactContextBaseJavaModule", "ModuleDefinition"],
    };
    if !markers.iter().any(|m| source.contains(m)) {
        return;
    }
    let text = Text::new(source, false);
    let file = File {
        path,
        language,
        text: &text,
    };
    let methods = |data: &Value| -> Vec<(String, Value)> {
        data["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| matches!(n["kind"].as_str(), Some("method" | "function")))
            .filter_map(|n| {
                Some((
                    n["name"].as_str()?.split(':').next()?.to_owned(),
                    n["id"].clone(),
                ))
            })
            .collect()
    };
    let mut exports = Exports(Map::new());
    let mut module = None;
    match language {
        "objc" => {
            let class = file.first(&IMPLEMENTATION);
            if let Some((_, name)) = file.first(&EXPORT_MODULE) {
                module = Some(name).filter(|n| !n.is_empty()).or_else(|| {
                    let class = class?.1;
                    Some(
                        class
                            .strip_prefix("RCT")
                            .filter(|n| !n.is_empty())
                            .unwrap_or(class),
                    )
                });
            }
            if let Some(module) = module {
                let mut seen = BTreeSet::new();
                // The reference lists plain exports before renamed ones.
                let mut found: Vec<_> = text.find(&EXPORT_METHOD).collect();
                found.sort_by_key(|m| m.get(1).is_some());
                for m in found {
                    let selector = &m[2];
                    let name = m.get(1).map_or(selector, |n| n.as_str());
                    if seen.insert(name.to_owned()) {
                        file.push(
                            out,
                            (m.get(0).unwrap().start(), 0, 0),
                            ("rn-export", &[module, ".", name], false),
                            ("method", name, &format!("{module}.{name}")),
                            format!("RCT_EXPORT_METHOD {selector} (module {module})"),
                            Some(format!("RCT_EXPORT_METHOD({selector}:…)")),
                        );
                        exports.add(name, &out[out.len() - 1]["id"]);
                    }
                }
            }
            if let Some((at, class)) = class {
                if let Some(name) = view(class).filter(|_| text.has(&VIEW_PROPERTY)) {
                    file.component(
                        out,
                        (at, 0, name.len()),
                        name,
                        format!("Legacy Paper ViewManager component '{name}' (from @implementation {class})"),
                        format!("RCT_EXPORT_MODULE() // ViewManager: {class}"),
                    );
                    let mut seen = BTreeSet::new();
                    for m in text
                        .find(&VIEW_PROPERTY)
                        .filter(|m| seen.insert(m[1].to_owned()))
                    {
                        let at = m.get(0).unwrap().start();
                        file.property(
                            out,
                            at,
                            name,
                            &m[1],
                            format!("Legacy Paper view prop '{}' on {name}", &m[1]),
                        );
                    }
                }
            }
        }
        "java" | "kotlin" => {
            let class = file.first(&JVM_MODULE).map(|c| c.1);
            if class.is_some() || text.has(&REACT_METHOD) {
                module = file
                    .first(&GET_NAME)
                    .map(|n| n.1)
                    .or(class.map(|c| c.strip_suffix("Module").unwrap_or(c)));
                let nodes = methods(data);
                for m in text.find(&REACT_METHOD) {
                    if let Some((_, id)) = nodes.iter().find(|(n, _)| *n == m[1]) {
                        exports.add(&m[1], id);
                    }
                }
            }
            if let Some((at, class)) = file.first(&JVM_CLASS).filter(|_| text.has(&REACT_PROP)) {
                if let Some(name) = view(class) {
                    file.component(
                        out,
                        (at, 0, name.len()),
                        name,
                        format!("Android view-manager component '{name}' (from class {class})"),
                        format!("class {class} : ViewManager"),
                    );
                    let mut seen = BTreeSet::new();
                    for m in text
                        .find(&REACT_PROP)
                        .filter(|m| seen.insert(m[1].to_owned()))
                    {
                        let at = m.get(0).unwrap().start();
                        file.property(
                            out,
                            at,
                            name,
                            &m[1],
                            format!("Android @ReactProp prop '{}' on {name}", &m[1]),
                        );
                    }
                }
            }
        }
        _ => {}
    }
    if let Some(class) = file
        .first(&EXPO_CLASS)
        .filter(|_| language != "objc" && language != "java")
    {
        let name = file.first(&EXPO_NAME).unwrap_or(class).1;
        let mut seen = BTreeSet::new();
        for m in text.find(&EXPO_DECLARATION) {
            let at = m.get(0).unwrap().start();
            let (kind, method) = (&m[1], &m[2]);
            if !seen.insert((method.to_owned(), text.line(at))) {
                continue;
            }
            let column = text.column(at);
            file.push(
                out,
                (at, column, column + kind.len() + method.len() + 4),
                ("expo-module", &[name, method], true),
                ("method", method, &format!("{name}.{method}")),
                format!("Expo Modules {kind}(\"{method}\") in {name}"),
                Some(format!("{kind}(\"{method}\")")),
            );
            exports.add(method, &out[out.len() - 1]["id"]);
            module = Some(name);
        }
    }
    if let Some(module) = module {
        // A TurboModule implements its spec with ordinary methods.
        let mut plain = Exports(Map::new());
        for (name, id) in methods(data) {
            plain.add(&name, &id);
        }
        data["nativeExports"] = json!({"module": module, "methods": exports.0, "plain": plain.0});
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::{annotate, found};

    #[test]
    fn exported_methods_carry_their_javascript_name() {
        let source = "@implementation RCTGeo\nRCT_EXPORT_MODULE()\nRCT_REMAP_METHOD(find, locate:(BOOL)x) {}\nRCT_EXPORT_METHOD(ping:(id)cb) {}\n// RCT_EXPORT_METHOD(gone)\n@end";
        let mut data = json!({"nodes": [], "unresolvedReferences": []});
        annotate(&mut data, "a.m", "objc", source);
        assert_eq!(data["nativeExports"]["module"], "Geo");
        let names: Vec<_> = data["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["qualifiedName"].clone())
            .collect();
        assert_eq!(names, ["a.m::Geo.ping", "a.m::Geo.find"]);
        assert_eq!(
            found("a.m", "objc", &source.replace("_MODULE", "_THING")).0,
            [""; 0]
        );
    }

    #[test]
    fn view_managers_and_specs() {
        let objc = "@implementation RCTChartViewManager\nRCT_EXPORT_VIEW_PROPERTY(a, B)\nRCT_CUSTOM_VIEW_PROPERTY(a, B, C) {}\n@end";
        assert_eq!(found("a.m", "objc", objc).0, ["1 Chart", "2 a"]);
        assert_eq!(
            found("a.m", "objc", &objc.replace("Manager", "Thing")).0,
            [""; 0]
        );
        let java = "class ChartManager extends SimpleViewManager<X> {\n@ReactProp(name = \"b\")\nvoid setB() {} }";
        assert_eq!(found("A.java", "java", java).0, ["1 Chart", "2 b"]);
        let spec = "export interface NativeProps extends ViewProps {\n  tintColor: string;\n  // no: string;\n  tint?: { deep: 1 };\n  onTap: () => void;\n}\nexport default codegenNativeComponent<NativeProps>('Rate');";
        assert_eq!(
            found("a.ts", "typescript", spec).0,
            ["7 Rate", "2 tintColor", "4 tint"]
        );
        assert_eq!(
            found("a.ts", "typescript", &spec.replace("codegen", "other")).0,
            [""; 0]
        );
    }

    #[test]
    fn expo_modules_need_the_base_class() {
        let source = "class M : Module() {\n  fun definition() = ModuleDefinition {\n    Name(\"X\")\n    AsyncFunction<Float>(\"a\") { }\n    // Function(\"gone\")\n  }\n}";
        assert_eq!(found("M.kt", "kotlin", source).0, ["4 a"]);
        assert_eq!(
            found("M.kt", "kotlin", &source.replace(": Module", ": Other")).0,
            [""; 0]
        );
    }

    #[test]
    fn local_names_of_native_modules() {
        let source = "const { A, B: C } = NativeModules;\nconst D = NativeModules.E;\nconst f = requireNativeModule<X>('G');\nexport interface Spec extends TurboModule {\n  now(): number;\n  later: () => void;\n}\nexport default TurboModuleRegistry.get<Spec>('H');";
        let mut data = json!({"nodes": [], "unresolvedReferences": []});
        annotate(&mut data, "a.ts", "typescript", source);
        assert_eq!(
            data["nativeModules"],
            json!({"A": "A", "C": "B", "D": "E", "f": "G"})
        );
        assert_eq!(data["nativeDefault"], "H");
        assert_eq!(data["nativeSpec"], json!(["now"]));
    }
}
