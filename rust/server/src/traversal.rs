// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Experimental: edges of published generations from a CSR snapshot in memory.
//! `FREECG_TRAVERSAL` is `direct`, `csr` or `csr-wait`, as for `freecg mcp`.
//! Snapshots are not written to disk, where they could outlive a restored
//! database. Callers have checked access and visibility before.
use freecg_contracts::{Direction, Edge, Error, Reader, Result, View};
use freecg_csr::Layer;
use freecg_server::store::TeamReader;
use std::sync::{atomic::AtomicBool, Arc, Mutex};

/// Generations kept, most recently used last.
const KEPT: usize = 4;
/// With the time of publication: a restored database can reuse a number.
type Kept = Vec<(View, i64, Arc<Layer<TeamReader>>)>;
static GRAPHS: Mutex<Kept> = Mutex::new(Vec::new());

/// Whether to use snapshots, and to wait for them.
fn mode() -> Result<Option<bool>> {
    match std::env::var("FREECG_TRAVERSAL").as_deref() {
        Err(_) | Ok("direct") => Ok(None),
        Ok("csr") => Ok(Some(false)),
        Ok("csr-wait") => Ok(Some(true)),
        _ => Err(Error::Unsupported),
    }
}

pub fn edges(
    reader: &TeamReader,
    ids: &[String],
    direction: Direction,
    cancel: &AtomicBool,
    limit: usize,
) -> Result<Vec<Vec<Edge>>> {
    let Some(wait) = mode()? else {
        return reader.bounded_edges(ids, direction, cancel, limit);
    };
    let layer = {
        let mut kept = GRAPHS.lock().map_err(|_| Error::Conflict)?;
        let known = kept
            .iter()
            .position(|(view, at, _)| view == reader.view() && *at == reader.published());
        let entry = match known {
            Some(at) => kept.remove(at),
            None => {
                let base = Arc::new(reader.clone());
                let layer = Layer::start(base, None, |r, cancel| r.ids(cancel), wait);
                (reader.view().clone(), reader.published(), layer)
            }
        };
        let layer = entry.2.clone();
        kept.push(entry);
        let extra = kept.len().saturating_sub(KEPT);
        kept.drain(..extra);
        layer
    };
    // The store stops reading at the limit, so let it answer until then.
    if !matches!(layer.usage().state, "built" | "loaded") {
        return layer.store().bounded_edges(ids, direction, cancel, limit);
    }
    let slots = layer.edges(ids, direction, cancel)?;
    if slots.iter().map(Vec::len).sum::<usize>() > limit {
        return Err(Error::Unsupported);
    }
    Ok(slots)
}

/// What serves this view, for measurements.
pub fn describe(view: &View) -> String {
    let kept = GRAPHS.lock().ok();
    let layer = kept.and_then(|kept| Some(kept.iter().rfind(|(v, ..)| v == view)?.2.clone()));
    layer.map_or_else(|| "direct".into(), |layer| layer.usage().to_string())
}
