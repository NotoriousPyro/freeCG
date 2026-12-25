// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! The strategy and confidence the reference records. Its framework resolvers
//! rank a name by suffix, kind and conventional directory before exact-name
//! matching, and the higher confidence wins. Ties go to the framework.
use super::super::{nodes, ranking, reachable, Files, Names};
use super::text;
use crate::parallel;
use crate::value::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

struct Rule {
    suffixes: &'static [&'static str],
    prefixes: &'static [&'static str],
    /// `^[A-Z][a-zA-Z]+$`
    pascal: bool,
    kinds: &'static [&'static str],
    directories: &'static [&'static str],
    confidence: f64,
}

const fn rule(
    suffixes: &'static [&'static str],
    kinds: &'static [&'static str],
    directories: &'static [&'static str],
    confidence: f64,
) -> Rule {
    Rule {
        suffixes,
        prefixes: &[],
        pascal: false,
        kinds,
        directories,
        confidence,
    }
}

const fn pascal(
    kinds: &'static [&'static str],
    directories: &'static [&'static str],
    confidence: f64,
) -> Rule {
    Rule {
        pascal: true,
        ..rule(&[], kinds, directories, confidence)
    }
}

const CLASS: &[&str] = &["class"];
const SERVICE: &[&str] = &["class", "interface"];
const FUNCTION: &[&str] = &["function"];
const VARIABLE: &[&str] = &["variable"];
const HOLDER: &[&str] = &["class", "struct"];

const SPRING: &[Rule] = &[
    rule(&["Service"], SERVICE, &["/service/", "/services/"], 0.85),
    rule(
        &["Repository"],
        SERVICE,
        &["/repository/", "/repositories/"],
        0.85,
    ),
    rule(
        &["Controller"],
        CLASS,
        &["/controller/", "/controllers/"],
        0.85,
    ),
    pascal(
        CLASS,
        &["/entity/", "/entities/", "/model/", "/models/", "/domain/"],
        0.7,
    ),
    rule(
        &["Component", "Config"],
        CLASS,
        &["/component/", "/components/", "/config/"],
        0.8,
    ),
];
const DJANGO: &[Rule] = &[
    rule(&["Model"], CLASS, &["models"], 0.8),
    rule(
        &["View", "ViewSet"],
        &["class", "function"],
        &["views"],
        0.8,
    ),
    rule(&["Form"], CLASS, &["forms"], 0.8),
];
const FLASK: &[Rule] = &[rule(&["_bp", "_blueprint"], VARIABLE, &[], 0.8)];
const FASTAPI: &[Rule] = &[
    rule(
        &["_router"],
        VARIABLE,
        &["/routers/", "/api/", "/routes/", "/endpoints/"],
        0.8,
    ),
    Rule {
        prefixes: &["get_", "Depends"],
        ..rule(&[], FUNCTION, &["/dependencies/", "/deps/", "/core/"], 0.75)
    },
];
const ASPNET: &[Rule] = &[
    rule(&["Controller"], CLASS, &["/Controllers/"], 0.85),
    Rule {
        prefixes: &["I"],
        ..rule(
            &["Service"],
            SERVICE,
            &["/Services/", "/Service/", "/Application/"],
            0.85,
        )
    },
    rule(
        &["Repository"],
        SERVICE,
        &[
            "/Repositories/",
            "/Repository/",
            "/Data/",
            "/Infrastructure/",
        ],
        0.85,
    ),
    pascal(
        CLASS,
        &["/Models/", "/Model/", "/Entities/", "/Entity/", "/Domain/"],
        0.7,
    ),
    rule(
        &["ViewModel", "Dto"],
        CLASS,
        &["/ViewModels/", "/ViewModel/", "/DTOs/", "/Dto/"],
        0.8,
    ),
];
const GO: &[Rule] = &[
    Rule {
        prefixes: &["Handle"],
        ..rule(
            &["Handler"],
            FUNCTION,
            &[
                "/handler/",
                "/handlers/",
                "/api/",
                "/routes/",
                "/controller/",
                "/controllers/",
            ],
            0.8,
        )
    },
    rule(
        &["Service", "Repository", "Store"],
        &["struct", "interface"],
        &[
            "/service/",
            "/services/",
            "/repository/",
            "/store/",
            "/pkg/",
        ],
        0.8,
    ),
    Rule {
        prefixes: &["Auth", "Log"],
        ..rule(
            &["Middleware"],
            FUNCTION,
            &["/middleware/", "/middlewares/"],
            0.75,
        )
    },
    pascal(
        &["struct"],
        &[
            "/model/",
            "/models/",
            "/entity/",
            "/entities/",
            "/domain/",
            "/pkg/",
        ],
        0.7,
    ),
];
const RUST: &[Rule] = &[
    Rule {
        prefixes: &["handle_"],
        ..rule(
            &["_handler"],
            FUNCTION,
            &[
                "/handlers/",
                "/handler/",
                "/api/",
                "/routes/",
                "/controllers/",
            ],
            0.8,
        )
    },
    rule(
        &["Service", "Repository"],
        &["struct", "trait"],
        &["/services/", "/service/", "/repository/", "/domain/"],
        0.8,
    ),
    pascal(
        &["struct"],
        &[
            "/models/",
            "/model/",
            "/entities/",
            "/entity/",
            "/domain/",
            "/types/",
        ],
        0.7,
    ),
];
const SWIFTUI: &[Rule] = &[
    rule(
        &["View"],
        &["struct", "component"],
        &["/Views/", "/View/", "/Screens/", "/Components/", "/UI/"],
        0.85,
    ),
    rule(
        &["ViewModel", "Store", "Manager"],
        CLASS,
        &[
            "/ViewModels/",
            "/ViewModel/",
            "/Stores/",
            "/Managers/",
            "/Services/",
        ],
        0.85,
    ),
    pascal(
        HOLDER,
        &["/Models/", "/Model/", "/Entities/", "/Domain/"],
        0.7,
    ),
];
const UIKIT: &[Rule] = &[
    rule(
        &["ViewController"],
        CLASS,
        &[
            "/ViewControllers/",
            "/ViewController/",
            "/Controllers/",
            "/Screens/",
        ],
        0.85,
    ),
    rule(
        &["View"],
        CLASS,
        &["/Views/", "/View/", "/UI/", "/Components/"],
        0.8,
    ),
    rule(
        &["Cell"],
        CLASS,
        &[
            "/Cells/",
            "/Cell/",
            "/Views/",
            "/TableViewCells/",
            "/CollectionViewCells/",
        ],
        0.85,
    ),
    rule(&["Delegate", "DataSource"], &["protocol"], &[], 0.8),
];
const VAPOR: &[Rule] = &[
    rule(
        &["Controller"],
        HOLDER,
        &["/Controllers/", "/Controller/", "/Routes/"],
        0.85,
    ),
    pascal(
        CLASS,
        &["/Models/", "/Model/", "/Entities/", "/Database/"],
        0.75,
    ),
    rule(
        &["Middleware"],
        HOLDER,
        &["/Middleware/", "/Middlewares/"],
        0.8,
    ),
];

/// Reference registration order, with the languages each resolver runs for.
const FRAMEWORKS: [(&str, &[&str], &[Rule]); 11] = [
    ("django", &["python"], DJANGO),
    ("flask", &["python"], FLASK),
    ("fastapi", &["python"], FASTAPI),
    ("rails", &["ruby"], &[]),
    ("spring", &["java", "kotlin"], SPRING),
    ("go", &["go"], GO),
    ("rust", &["rust"], RUST),
    ("aspnet", &["csharp"], ASPNET),
    ("swiftui", &["swift"], SWIFTUI),
    ("uikit", &["swift"], UIKIT),
    ("vapor", &["swift"], VAPOR),
];

fn family(language: &str) -> &str {
    match language {
        "java" | "kotlin" | "scala" => "jvm",
        "swift" | "objc" => "apple",
        "typescript" | "tsx" | "javascript" | "jsx" | "arkts" => "web",
        "c" | "cpp" => "c",
        "csharp" | "razor" => "dotnet",
        other => other,
    }
}

fn known(family: &str) -> bool {
    matches!(family, "jvm" | "apple" | "web" | "c" | "dotnet")
}

impl Rule {
    fn accepts(&self, name: &str) -> bool {
        self.suffixes.iter().any(|s| name.ends_with(s))
            || self
                .prefixes
                .iter()
                .any(|p| name.starts_with(p) && name.len() > 1)
            || self.pascal
                && name.len() > 1
                && name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.bytes().all(|b| b.is_ascii_alphabetic())
    }

    fn pick<'a>(&self, pool: &[&'a Value]) -> Option<&'a Value> {
        let fits = |n: &&&Value| self.kinds.contains(&text(n, "kind"));
        let preferred = pool.iter().filter(fits).find(|n| {
            let path = text(n, "filePath");
            self.directories.iter().any(|d| path.contains(d))
        });
        preferred.or_else(|| pool.iter().find(fits)).copied()
    }
}

pub(super) struct Verdict<'a> {
    pub node: &'a Value,
    pub strategy: &'static str,
    pub confidence: f64,
}

pub(super) struct Labels<'a> {
    files: &'a Files,
    active: BTreeSet<&'a str>,
    /// Declarations by name, in the reference's lookup order.
    names: OnceLock<Names<'a>>,
    selectors: BTreeMap<String, Vec<&'a Value>>,
}

impl<'a> Labels<'a> {
    pub(super) fn new(files: &'a Files) -> Self {
        let mut active: BTreeSet<_> = files
            .values()
            .filter_map(|f| f["server"]["frameworks"].as_array())
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        // The reference runs its Go resolver on every Go file.
        if files.keys().any(|p| p.ends_with(".go")) {
            active.insert("go");
        }
        // Bridging needs callers on the Swift side.
        let swift = files.keys().any(|p| p.ends_with(".swift"));
        let all: Vec<_> = files.values().filter(|_| swift).collect();
        let objc = parallel::map(&all, |file| {
            let methods = nodes(file).filter(|n| n["language"] == "objc" && n["kind"] == "method");
            methods.collect::<Vec<_>>()
        });
        let objc = objc.into_iter().flatten();
        Self {
            files,
            active,
            names: OnceLock::new(),
            selectors: super::bridge::index(objc),
        }
    }

    pub(super) fn selectors(&self, base: &str) -> impl Iterator<Item = &'a Value> + '_ {
        self.selectors.get(base).into_iter().flatten().copied()
    }

    pub(super) fn any(&self) -> bool {
        FRAMEWORKS
            .iter()
            .any(|(name, _, rules)| !rules.is_empty() && self.active(name))
    }

    pub(super) fn active(&self, framework: &str) -> bool {
        self.active.contains(framework)
    }

    pub(super) fn pool(&self, name: &str) -> &[&'a Value] {
        let names = self.names.get_or_init(|| {
            // No framework is in these languages, so their names make no other name ambiguous.
            let own = |n: &Value| n["kind"] != "import" && !super::super::apart(n);
            let mut names = Names::of(self.files, own);
            names.sort_by_key(|n| {
                (
                    text(n, "filePath"),
                    n["startLine"].as_u64(),
                    text(n, "kind"),
                    text(n, "id"),
                )
            });
            names
        });
        names.get(name).map_or(&[], Vec::as_slice)
    }

    /// Whether a framework rule can choose a target of a kind for a name, with more than
    /// some confidence.
    pub(super) fn ruled(&self, language: &str, name: &str, kind: &str, more: f64) -> bool {
        // A twin can have another kind.
        let fits = |rule: &Rule| language == "swift" || rule.kinds.contains(&kind);
        FRAMEWORKS.iter().any(|(framework, languages, rules)| {
            languages.contains(&language)
                && (rules.iter())
                    .any(|rule| rule.confidence > more && fits(rule) && rule.accepts(name))
                && self.active(framework)
        })
    }

    fn framework(&self, language: &str, name: &str, pool: &[&'a Value]) -> Option<Verdict<'a>> {
        let mut best: Option<Verdict<'a>> = None;
        for (framework, languages, rules) in FRAMEWORKS {
            if !languages.contains(&language) || !self.active(framework) {
                continue;
            }
            let found = rules
                .iter()
                .filter(|rule| rule.accepts(name))
                .find_map(|rule| Some((rule.pick(pool)?, rule.confidence)));
            if let Some((node, confidence)) = found {
                if best.as_ref().is_none_or(|b| confidence > b.confidence) {
                    best = Some(Verdict {
                        node,
                        strategy: "framework",
                        confidence,
                    });
                }
            }
        }
        best
    }

    /// Declarations that a site can mean, by language.
    fn gated(&self, language: &str, site: &Value) -> Option<Vec<&'a Value>> {
        let name = site["referenceName"].as_str()?;
        let home = family(language);
        let gate: fn(&str, &str) -> bool = match text(site, "referenceKind") {
            "references" | "function_ref" => |a, b| a == b,
            "imports" => |a, b| a == b || !known(a) || !known(b),
            _ => |_, _| true,
        };
        let pool = self.pool(name).iter().copied();
        let pool = pool.filter(|n| gate(home, family(text(n, "language"))));
        Some(pool.collect())
    }

    /// What framework rules and exact-name ranking choose for a bare name.
    pub(super) fn verdict(&self, path: &str, language: &str, site: &Value) -> Option<Verdict<'a>> {
        self.verdict_if(path, language, site, |_| true)
    }

    /// The same, or `None` if the choice of the framework rules is not `wanted`. Ranking
    /// all declarations of a name takes long.
    pub(super) fn verdict_if(
        &self,
        path: &str,
        language: &str,
        site: &Value,
        wanted: impl Fn(Option<&Verdict<'a>>) -> bool,
    ) -> Option<Verdict<'a>> {
        let name = site["referenceName"].as_str()?;
        let pool = self.gated(language, site)?;
        let ruled = self.framework(language, name, &pool);
        if !wanted(ruled.as_ref()) {
            return None;
        }
        let visible: Vec<_> = pool
            .into_iter()
            .filter(|n| reachable(self.files, path, site, n))
            .collect();
        let exact = ranking::choose(path, language, site, &visible);
        match (ruled, exact) {
            (Some(rule), Some((_, confidence))) if rule.confidence >= confidence => Some(rule),
            (_, Some((node, confidence))) => Some(Verdict {
                node,
                strategy: "exact-match",
                confidence,
            }),
            (rule, None) => rule,
        }
    }

    /// Metadata for a proven target. When name ranking would have picked
    /// something else, the file's own binding decided.
    pub(super) fn label(
        &self,
        path: &str,
        language: &str,
        site: &Value,
        node: &Value,
    ) -> (&'static str, f64) {
        self.verdict(path, language, site)
            .filter(|v| v.node["id"] == node["id"])
            .map_or(("import", 0.9), |v| (v.strategy, v.confidence))
    }
}
