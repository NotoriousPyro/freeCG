// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Time native extraction with and without checkout-only syntax evidence.
//! The resolve mode also times resolution of the complete file set.
use freecg_extraction::files::Files;
use freecg_extraction::local::Extractor;
use freecg_extraction::value::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{self, BufRead, Write};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (hints, link) = match std::env::args().nth(1).as_deref() {
        Some("raw") => (false, false),
        Some("hints") => (true, false),
        Some("resolve") => (true, true),
        _ => return Err("expected raw, hints or resolve".into()),
    };
    let mut input = io::stdin().lock();
    let mut line = String::new();
    input.read_line(&mut line)?;
    let cases: Vec<(String, String)> = serde_json::from_str(&line)?;
    drop(line);
    let start = Instant::now();
    let mut results: Vec<_> = cases
        .iter()
        .map(|(file, source)| {
            if hints {
                Extractor::Native.extract_for_resolution(file, "typescript", source)
            } else {
                Extractor::Native.extract(file, "typescript", source)
            }
        })
        .collect();
    let mut links = None;
    let mut files = Files::new();
    if link {
        for ((file, _), result) in cases.iter().zip(results.drain(..)) {
            files.insert(file.clone(), result?);
        }
        links = Some(freecg_extraction::resolve::resolve(&files));
    }
    let elapsed = start.elapsed().as_nanos();
    println!("{elapsed}");
    io::stdout().flush()?;
    // Keep decoded files alive until the parent samples private bytes.
    input.read_line(&mut String::new())?;
    let mut rows = Vec::new();
    let mut full = Sha256::new();
    if let Some(links) = links {
        serde_json::to_writer(&mut full, &links.edges)?;
        println!("{:x}", full.finalize());
        println!("{}", links.edges.len());
        return Ok(());
    }
    for ((file, _), result) in cases.iter().zip(results) {
        let mut data = match result {
            Ok(data) => data,
            Err(reason) => {
                let failure = json!({"deferred":file,"reason":reason});
                serde_json::to_writer(&mut full, &failure)?;
                rows.push(failure);
                continue;
            }
        };
        let obj = data.as_object_mut().ok_or("expected object")?;
        obj.remove("durationMs");
        for node in obj
            .get_mut("nodes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            node.as_object_mut().unwrap().remove("updatedAt");
        }
        serde_json::to_writer(&mut full, &data)?;
        let obj = data.as_object_mut().unwrap();
        for key in [
            "stars",
            "localExports",
            "defaultExport",
            "inlineDefault",
            "ambient",
        ] {
            obj.remove(key);
        }
        for site in obj
            .get_mut("unresolvedReferences")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let site = site.as_object_mut().unwrap();
            site.remove("parameterCall");
            site.remove("collectionCall");
            site.remove("factory");
        }
        rows.push(data);
    }
    println!("{:x}", full.finalize());
    serde_json::to_writer(io::stdout().lock(), &rows)?;
    Ok(())
}
