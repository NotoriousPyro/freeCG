// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::Reader;
use freecg_sync::client::{offline, update, Offline, Server, Update};
use serde_json::json;
use std::{env, path::Path, sync::atomic::AtomicBool};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [mode, dir, repo, options @ ..] = args.as_slice() else {
        return Err("expected mode cache repository".into());
    };
    let root = Path::new(dir);
    if mode == "offline" {
        let Offline {
            graph,
            path,
            reader,
        } = offline(root, repo)?;
        let cancel = AtomicBool::new(false);
        #[cfg(feature = "native")]
        if let [checkout] = options {
            let inventory = graph
                .files
                .iter()
                .map(|(p, f)| (p.clone(), f.content_hash.clone()))
                .collect();
            let extractor = freecg_overlay::checkout::Extractor::local()?;
            let local = freecg_overlay::checkout::Checkout::synced(
                root,
                Path::new(checkout),
                &extractor.config(),
                reader,
                inventory,
            )
            .and_then(|checkout| checkout.with_extractor(extractor))
            .map_err(|_| "checkout")?;
            let state = local.sync(&cancel).map_err(|e| format!("overlay {e:?}"))?;
            let nodes = state
                .reader()
                .nodes(&state.ids(&cancel).map_err(|_| "ids")?, &cancel)
                .map_err(|_| "nodes")?;
            println!(
                "{}",
                json!({"generation":graph.generation,"changed":state.changed,"nodes":nodes,"reused":state.reused})
            );
            return Ok(());
        }
        let ids = reader.ids(&cancel).map_err(|_| "ids")?;
        let nodes = reader.nodes(&ids, &cancel).map_err(|_| "nodes")?;
        println!(
            "{}",
            json!({"generation":graph.generation,"path":path,"nodes":nodes})
        );
        return Ok(());
    }

    let action = match (mode.as_str(), options) {
        ("rollback", []) => Update::Rollback,
        ("fetch" | "refresh", [port, generation]) => Update::Fetch {
            server: Server::local(port.parse()?),
            generation: generation.parse()?,
            refresh: mode == "refresh",
        },
        _ => return Err("expected rollback or fetch/refresh port generation".into()),
    };
    println!("{}", update(root, repo, action)?);
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
