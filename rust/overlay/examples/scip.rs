// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Probe committed native graph publication with optional SCIP evidence.
use freecg_overlay::checkout::{bootstrap, bootstrap_scip, Extractor, ScipIndex};
use std::{path::PathBuf, sync::atomic::AtomicBool};
fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [cache, checkout, backup, paths @ ..] = args.as_slice() else {
        return Err("cache checkout backup [index.scip or directory ...]".into());
    };
    let cancel = AtomicBool::new(false);
    let mut config = Extractor::Native.config();
    let (pin, parsed) = match paths {
        [] => bootstrap(
            cache,
            checkout,
            backup,
            &Extractor::Native.config(),
            &cancel,
        ),
        _ => ScipIndex::read_many(paths.iter().map(PathBuf::as_path)).and_then(|index| {
            config = index.config();
            bootstrap_scip(cache, checkout, backup, &index, &cancel)
        }),
    }
    .map_err(|e| format!("{e:?}"))?;
    let local = freecg_overlay::checkout::Checkout::open(cache, checkout, checkout, &config)
        .map_err(|e| format!("{e:?}"))?;
    let snap = local.sync(&cancel).map_err(|e| format!("{e:?}"))?;
    let mut scip_edges = Vec::new();
    for d in [
        freecg_contracts::Direction::Incoming,
        freecg_contracts::Direction::Outgoing,
    ] {
        let links = snap
            .reader()
            .edges(&snap.ids(&cancel).unwrap(), d, &cancel)
            .map_err(|e| format!("{e:?}"))?;
        scip_edges.push(
            links
                .into_iter()
                .flatten()
                .filter(|e| e.provenance.as_deref() == Some("scip"))
                .count(),
        );
    }
    println!(
        "{}",
        serde_json::json!({"scip_edges":scip_edges,"path":pin.path(),"parsed":parsed,"sha256":pin.sha256})
    );
    Ok(())
}
