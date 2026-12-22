// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_extraction::files::Files;
use std::collections::BTreeMap;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files: Files = serde_json::from_reader(std::io::stdin().lock())?;
    let result = freecg_extraction::resolve::resolve(&files);
    let edges = serde_json::to_value(result.edges)?;
    let unresolved = serde_json::to_value(result.unresolved)?;
    let out = BTreeMap::from([("edges", edges), ("unresolved", unresolved)]);
    serde_json::to_writer(std::io::stdout().lock(), &out)?;
    Ok(())
}
