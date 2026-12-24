// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Repositories published on a team server. A graph is fetched once per
//! generation and read from the local cache. Source is requested file by file.
//! The server checks every request against the grants of the token's owner.
use crate::cache;
use freecg_extraction::notebook;
use freecg_overlay::{catalog::Catalog, checkout::Snapshot};
use freecg_sync::{
    client::{self, Offline, Server, Update},
    hash,
};
use serde_json::{json, Value};
use std::{path::Path, sync::atomic::AtomicBool};

/// Apart from `freecg fetch`, whose user chooses the generation to keep.
const CACHE: &str = "freecg-team-v1";

pub struct Published {
    pub name: String,
    pub generation: u64,
    /// Milliseconds since 1970. Older servers do not send it.
    pub time: Option<u64>,
}

pub fn list(server: &Server) -> Result<Vec<Published>, String> {
    let rows = client::request(server, json!({"op": "list"}), &mut 0)
        .map_err(|e| format!("team server: {e}"))?;
    (rows.as_array().into_iter().flatten())
        .map(|row| {
            Some(Published {
                name: row["repository"].as_str()?.into(),
                generation: row["generation"].as_u64()?,
                time: row["published"].as_u64(),
            })
        })
        .collect::<Option<_>>()
        .filter(|_| rows.is_array())
        .ok_or_else(|| "team server: invalid reply".into())
}

/// `shop@main` is the version `main` of `shop`. A leading `@` is part of the name.
pub fn split(name: &str) -> (&str, Option<&str>) {
    let at = name.char_indices().skip(1).find(|(_, c)| *c == '@');
    match at.map(|(i, _)| (&name[..i], &name[i + 1..])) {
        Some((repository, version)) if !version.is_empty() => (repository, Some(version)),
        _ => (name, None),
    }
}

pub struct Team {
    server: Server,
    name: String,
    generation: u64,
    pub catalog: Catalog,
}

impl Team {
    pub fn open(
        cache: &Path,
        server: &Server,
        name: &str,
        generation: u64,
    ) -> Result<Self, String> {
        let root = cache::child(cache, CACHE, true)?;
        let action = Update::Fetch {
            server: server.clone(),
            generation,
            refresh: false,
        };
        client::update(&root, name, action).map_err(|e| format!("team server: {e}"))?;
        let Offline { graph, reader, .. } =
            client::offline(&root, name).map_err(|e| format!("fetched graph: {e}"))?;
        if graph.generation != generation {
            return Err("fetched graph: another dashboard replaced it".into());
        }
        let mut ids = Vec::new();
        let mut files = std::collections::BTreeMap::new();
        for (path, file) in graph.files {
            ids.extend(file.nodes.into_iter().map(|node| node.id));
            files.insert(path, file.content_hash);
        }
        // There is no checkout to read a project name from.
        let snapshot = Snapshot::fetched(reader, ids, files);
        let catalog = Catalog::new(snapshot, &root, &AtomicBool::new(false))
            .map_err(|e| format!("fetched graph: {e:?}"))?;
        Ok(Self {
            server: server.clone(),
            name: name.into(),
            generation,
            catalog,
        })
    }

    /// Text of a file, if this token may read source and the server keeps it.
    pub fn source(&self, path: &str) -> Option<String> {
        let expected = self.catalog.snapshot().files.get(path)?;
        let request = json!({"op": "source", "repository": self.name,
            "generation": self.generation, "path": path});
        let reply: Value = client::request(&self.server, request, &mut 0).ok()?;
        let text = reply["content"].as_str()?;
        (hash(text.as_bytes()) == *expected)
            .then(|| notebook::readable(path, text.replace("\r\n", "\n")))
    }
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn versions_follow_the_repository_name() {
        assert_eq!(split("shop"), ("shop", None));
        assert_eq!(split("shop@"), ("shop@", None));
        assert_eq!(split("shop@fix/a@2"), ("shop", Some("fix/a@2")));
        assert_eq!(split("@org/shop@main"), ("@org/shop", Some("main")));
        assert_eq!(split("@org/shop"), ("@org/shop", None));
    }
}
