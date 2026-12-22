// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Move a checkout from the TypeScript reference to freeCG. The old settings,
//! database and agent configuration stay as they are.
use freecg_worktrees::{
    discover,
    inventory::{Project, PROJECT_FILES},
};
use serde_json::{json, Value};
use std::{fs, io::Write, path::Path};

const NOTE: &str =
    "The old .spannercg directory, spannercg.json and agent settings are unchanged. \
To return, start the old server again. To use freeCG in an agent, add the server below yourself.";

pub fn run(repo: &Path, write: bool) -> Result<Value, String> {
    let root = discover(repo, &Value::Null)
        .map_err(|_| "no Git checkout was found at or above that path")?
        .checkout_root;
    let [new, old] = PROJECT_FILES;
    let project = Project::load(&root);
    let settings = Value::from(project.settings());
    let pending = project.source == Some(old) && settings != json!({});
    let mut unused = Vec::new();
    if project.source == Some(old) {
        // Already read and checked by `load`.
        let raw = fs::read(root.join(old)).map_err(|e| format!("{old}: {e}"))?;
        if let Ok(Value::Object(all)) = serde_json::from_slice(&raw) {
            unused.extend(
                all.into_iter()
                    .map(|(k, _)| k)
                    .filter(|k| !["extensions", "exclude", "include"].contains(&k.as_str())),
            );
        }
    }
    if write && pending {
        let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
        fs::File::create_new(root.join(new))
            .and_then(|mut file| writeln!(file, "{text}"))
            .map_err(|e| format!("{new}: {e}"))?;
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(json!({
        "settings": {
            "from": project.source,
            "to": new,
            "state": match (project.source, pending) {
                (Some(name), _) if name == new => "current",
                (_, false) => "none needed",
                (_, true) if write => "written",
                (_, true) => "run again with --write to create it",
            },
            "values": settings,
            "unused": unused,
            "warnings": project.warnings,
        },
        "oldDatabase": root.join(".spannercg").is_dir(),
        "mcpServer": {"freecg": {"command": program, "args": ["mcp"]}},
        "note": NOTE,
    }))
}
