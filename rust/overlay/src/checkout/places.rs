// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;

/// A place that loads or calls code by a name which only the running program knows. No edge
/// can say what it reaches.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RunTimeName {
    pub path: String,
    pub line: u64,
    pub language: String,
    /// Node of the symbol around it, or of the file.
    pub symbol: Id,
    /// What looks the name up, for example `import_module`.
    pub call: String,
}

impl Checkout {
    /// Every such place in a view of this checkout. Unchanged files come from an index of the
    /// baseline and changed files from the extraction cache.
    pub fn run_time_names(
        &self,
        snapshot: &Snapshot,
        cancel: &AtomicBool,
    ) -> Result<Vec<RunTimeName>> {
        let mut found = self.base.query(|db| {
            let mut stmt = db.prepare_cached(
                "SELECT file_path,line,language,from_node_id,json_extract(candidates,'$[0]')
                 FROM unresolved_refs WHERE reference_name=? AND candidates IS NOT NULL",
            )?;
            let rows = stmt.query_map([freecg_extraction::resolve::RUN_TIME_NAME], |r| {
                Ok(RunTimeName {
                    path: r.get(0)?,
                    line: r.get(1)?,
                    language: r.get(2)?,
                    symbol: r.get(3)?,
                    call: r.get(4)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })?;
        let changed: BTreeSet<_> = snapshot.replaced.iter().collect();
        found.retain(|place| !changed.contains(&place.path));
        let files = &snapshot.files;
        let edited = changed.into_iter();
        let edited: Vec<_> = edited
            // Lean has no such places, and a checkout can have very many of its files.
            .filter(|path| self.project.language(path) != Some("lean"))
            .filter_map(|path| Some((path.clone(), files.get(path)?.clone())))
            .collect();
        for (path, file) in self.decoded(&edited, cancel)?.0 {
            for site in file.value()["runtime"].as_array().into_iter().flatten() {
                let text = |value: &Facts| value.as_str().map(str::to_owned).ok_or(Error::Corrupt);
                found.push(RunTimeName {
                    path: path.clone(),
                    line: site["line"].as_u64().ok_or(Error::Corrupt)?,
                    language: self.project.language(&path).unwrap_or_default().to_owned(),
                    symbol: text(&site["fromNodeId"])?,
                    call: text(&site["candidates"][0])?,
                });
            }
        }
        found.sort();
        Ok(found)
    }
}
