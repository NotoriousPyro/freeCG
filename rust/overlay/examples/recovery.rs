// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Integration probe for the local source slice. Invoked by baseline/recovery.py.
use freecg_contracts::{Direction, Error};
use freecg_overlay::checkout::{bootstrap_with, Checkout, Extractor};
use serde_json::json;
use std::{path::PathBuf, sync::atomic::AtomicBool};

fn main() -> Result<(), String> {
    let root = PathBuf::from(std::env::args_os().nth(1).ok_or("missing root")?);
    let cancel = AtomicBool::new(false);
    let extractor = Extractor::local()?;
    let config = extractor.config();
    let cache = root.join("cache");
    let main = root.join("main");
    let name = std::env::var("FREECG_EXTRACTOR").unwrap_or_default();
    let map = |e: Error| format!("{e:?}");
    let (_, parsed) = bootstrap_with(
        &cache,
        &main,
        &root.join(format!("{name}.db")),
        &config,
        &cancel,
        &extractor,
        &Default::default(),
    )
    .map_err(map)?;
    let workspace = Checkout::open(&cache, &main, &main, &config)
        .and_then(|c| c.with_extractor(extractor))
        .map_err(map)?;
    let snap = workspace.sync(&cancel).map_err(map)?;
    let reader = snap.reader();
    let nodes = reader
        .nodes(&snap.ids(&cancel).unwrap(), &cancel)
        .map_err(map)?;
    let edges: Vec<_> = reader
        .edges(&snap.ids(&cancel).unwrap(), Direction::Outgoing, &cancel)
        .map_err(map)?
        .into_iter()
        .flatten()
        .collect();
    let incoming: Vec<_> = reader
        .edges(&snap.ids(&cancel).unwrap(), Direction::Incoming, &cancel)
        .map_err(map)?
        .into_iter()
        .flatten()
        .collect();
    println!(
        "{}",
        json!({"nodes":nodes,"edges":edges,"incoming":incoming,"parsed":parsed+snap.parsed,"reused":snap.reused,"key":reader.view().repository})
    );
    Ok(())
}
