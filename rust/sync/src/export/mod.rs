// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Deterministic snapshot export: a full or delta `Patch` payload plus its `Manifest`.

use crate::{hash, Manifest, Patch, Snapshot, CHUNK, MAX_BYTES, VERSION};
use freecg_contracts::{Error, Result};

/// An encoded snapshot transfer: manifest metadata and the serialized `Patch` bytes.
#[derive(Clone, Debug)]
pub struct Export {
    pub manifest: Manifest,
    pub bytes: Vec<u8>,
}

impl Export {
    /// Encode `target` as a full Patch, or as a deterministic delta against `base`.
    /// Deltas cover added, changed and removed files; any change inside a `FileGraph`
    /// (including its outgoing edges) marks the file changed.
    pub fn build(target: &Snapshot, base: Option<&Snapshot>) -> Result<Self> {
        if let Some(base) = base {
            if base.repository != target.repository {
                return Err(Error::Conflict);
            }
        }
        let patch = match base {
            None => Patch {
                changed: target.files.clone(),
                removed: Vec::new(),
            },
            Some(base) => {
                let changed = target
                    .files
                    .iter()
                    .filter(|(path, graph)| base.files.get(*path) != Some(*graph))
                    .map(|(path, graph)| (path.clone(), graph.clone()))
                    .collect();
                let mut removed: Vec<String> = base
                    .files
                    .keys()
                    .filter(|path| !target.files.contains_key(*path))
                    .cloned()
                    .collect();
                removed.sort();
                Patch { changed, removed }
            }
        };
        let bytes = serde_json::to_vec(&patch).map_err(|_| Error::Corrupt)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::Unsupported);
        }
        let manifest = Manifest {
            version: VERSION,
            repository: target.repository.clone(),
            base: match base {
                Some(base) => Some(base.stamp()?),
                None => None,
            },
            target: target.stamp()?,
            bytes: bytes.len(),
            checksum: hash(&bytes),
        };
        Ok(Export { manifest, bytes })
    }

    /// Return chunk `index` of the payload. Every chunk is CHUNK bytes except the last.
    pub fn chunk(&self, index: usize) -> Result<&[u8]> {
        let start = index.checked_mul(CHUNK).ok_or(Error::Unsupported)?;
        if start >= self.bytes.len() {
            return Err(Error::Unsupported);
        }
        let end = (start + CHUNK).min(self.bytes.len());
        Ok(&self.bytes[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FileGraph;
    use freecg_contracts::{Edge, Node};
    use std::collections::BTreeMap;

    fn graph(tag: &str) -> FileGraph {
        FileGraph {
            content_hash: format!("hash-{tag}"),
            scip_doc_hash:None,
            language: "rust".to_string(),
            size: tag.len() as u64,
            nodes: vec![Node {
                id: format!("n-{tag}"),
                kind: "fn".to_string(),
                name: tag.to_string(),
                file: "src/lib.rs".to_string(),
                line: 1,
                column: 1,
                attributes: "{}".to_string(),
            }],
            edges: vec![Edge {
                source: format!("n-{tag}"),
                target: "n-other".to_string(),
                kind: "calls".to_string(),
                line: Some(1),
                column: Some(1),
                metadata: None,
                provenance: None,
            }],
        }
    }

    fn snapshot(repository: &str, generation: u64, files: &[(&str, &str)]) -> Snapshot {
        Snapshot {
            repository: repository.to_string(),
            generation,
            files: files
                .iter()
                .map(|(path, tag)| (path.to_string(), graph(tag)))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    #[test]
    fn full_when_no_base() {
        let target = snapshot("repo", 2, &[("a.rs", "a"), ("b.rs", "b")]);
        let export = Export::build(&target, None).unwrap();
        assert_eq!(export.manifest.version, VERSION);
        assert_eq!(export.manifest.repository, "repo");
        assert!(export.manifest.base.is_none());
        assert_eq!(export.manifest.target.generation, 2);
        assert_eq!(export.manifest.bytes, export.bytes.len());
        assert_eq!(export.manifest.checksum, hash(&export.bytes));
        let patch: Patch = serde_json::from_slice(&export.bytes).unwrap();
        assert_eq!(patch.changed.len(), 2);
        assert!(patch.removed.is_empty());
    }

    #[test]
    fn delta_reports_changed_edges_and_removed_files() {
        let base = snapshot("repo", 1, &[("a.rs", "a"), ("gone.rs", "g"), ("edge.rs", "e")]);
        let mut target = snapshot("repo", 2, &[("a.rs", "a"), ("b.rs", "b"), ("edge.rs", "e")]);
        // An outgoing-edge-only change must mark the file changed.
        target.files.get_mut("edge.rs").unwrap().edges[0].kind = "calls2".to_string();
        let export = Export::build(&target, Some(&base)).unwrap();
        assert_eq!(export.manifest.base.as_ref().unwrap().generation, 1);
        assert_eq!(export.manifest.target.generation, 2);
        let patch: Patch = serde_json::from_slice(&export.bytes).unwrap();
        let changed: Vec<&String> = patch.changed.keys().collect();
        assert_eq!(changed, vec!["b.rs", "edge.rs"]);
        assert_eq!(patch.removed, vec!["gone.rs".to_string()]);
        // Deterministic: rebuilding the same delta yields identical bytes.
        let again = Export::build(&target, Some(&base)).unwrap();
        assert_eq!(again.bytes, export.bytes);
    }

    #[test]
    fn chunks_resume_and_overflow() {
        let target = snapshot("repo", 1, &[("a.rs", "a"), ("b.rs", "b")]);
        let export = Export::build(&target, None).unwrap();
        let mut resumed = Vec::new();
        let mut index = 0;
        while let Ok(part) = export.chunk(index) {
            assert!(part.len() <= CHUNK);
            resumed.extend_from_slice(part);
            index += 1;
        }
        assert_eq!(resumed, export.bytes);
        assert!(export.chunk(index).is_err());
        assert!(export.chunk(usize::MAX).is_err());
    }

    #[test]
    fn rejects_cross_repository_base() {
        let base = snapshot("other", 1, &[]);
        let target = snapshot("repo", 2, &[]);
        assert!(matches!(
            Export::build(&target, Some(&base)),
            Err(Error::Conflict)
        ));
    }
}
