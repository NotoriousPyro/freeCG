// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use super::*;
use freecg_extraction::scip::{wire, Overlay};
use freecg_sqlite::layout;
use std::{collections::HashSet, io::Read};

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ARTIFACTS: usize = 4096;

/// An ordered, immutable set of compiler inputs. A document path is only
/// a lookup key in the graph. It is never opened on disk.
#[derive(Default)]
struct Inputs {
    artifacts: Vec<Vec<u8>>,
    hashes: Vec<String>,
    total: u64,
}

fn regular_metadata(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path).map_err(storage)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::Unsupported);
        }
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(Error::Unsupported);
    }
    Ok(meta)
}

impl Inputs {
    fn add(&mut self, path: &Path, expected: Option<&str>) -> Result<()> {
        if self.artifacts.len() >= MAX_ARTIFACTS || !regular_metadata(path)?.is_file() {
            return Err(Error::Unsupported);
        }
        let file = fs::File::open(path).map_err(storage)?;
        let remaining = MAX_BYTES - self.total;
        if file.metadata().map_err(storage)?.len() > remaining {
            return Err(Error::Unsupported);
        }
        let mut bytes = Vec::new();
        file.take(remaining + 1)
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.is_empty() {
            return Err(Error::Corrupt);
        }
        if bytes.len() as u64 > remaining {
            return Err(Error::Unsupported);
        }
        let digest = hash(&bytes);
        if expected.is_some_and(|expected| expected != digest) {
            return Err(Error::Corrupt);
        }
        self.total += bytes.len() as u64;
        self.artifacts.push(bytes);
        self.hashes.push(digest);
        Ok(())
    }

    fn walk(&mut self, path: &Path, depth: usize) -> Result<()> {
        if depth > 64 {
            return Err(Error::Unsupported);
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(path).map_err(storage)? {
            let entry = entry.map_err(storage)?;
            let p = entry.path();
            let dir = regular_metadata(&p)?.is_dir();
            if dir || p.extension().is_some_and(|ext| ext == "scip") {
                if entries.len() >= MAX_ARTIFACTS {
                    return Err(Error::Unsupported);
                }
                entries.push((p, dir));
            }
        }
        // Stable depth-first order. Explicit arguments bypass directory ordering.
        entries.sort_unstable();
        for (p, dir) in entries {
            if dir {
                self.walk(&p, depth + 1)?;
            } else {
                self.add(&p, None)?;
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<ScipIndex> {
        let digest = match self.hashes.as_slice() {
            [] => return Err(Error::Corrupt),
            [single] => single.clone(),
            hashes => hash(serde_json::to_vec(&("ordered-scip-v1", hashes)).map_err(storage)?),
        };
        Ok(ScipIndex {
            artifacts: self.artifacts,
            digest,
        })
    }
}

pub struct ScipIndex {
    artifacts: Vec<Vec<u8>>,
    digest: String,
}
impl ScipIndex {
    pub fn read(path: &Path) -> Result<Self> {
        Self::read_many([path])
    }

    /// Explicit local files or directories in the supplied order.
    pub fn read_many<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Result<Self> {
        let mut inputs = Inputs::default();
        for path in paths {
            if regular_metadata(path)?.is_dir() {
                let before = inputs.artifacts.len();
                inputs.walk(path, 0)?;
                if inputs.artifacts.len() == before {
                    return Err(Error::Corrupt);
                }
            } else {
                inputs.add(path, None)?;
            }
        }
        inputs.finish()
    }

    /// Trusted CI configuration only. No directory expansion or unpinned inputs.
    pub fn approved<'a>(files: impl IntoIterator<Item = (&'a Path, &'a str)>) -> Result<Self> {
        let mut inputs = Inputs::default();
        for (path, digest) in files {
            if !path.is_absolute() {
                return Err(Error::Unsupported);
            }
            inputs.add(path, Some(digest))?;
        }
        inputs.finish()
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn config(&self) -> Value {
        let mut config = Extractor::Native.config();
        config["scip_v1"] = if self.artifacts.len() == 1 {
            json!(self.digest)
        } else {
            json!({"ordered":self.digest,"count":self.artifacts.len()})
        };
        config
    }
    pub(super) fn bind(&self, files: &mut Files, cancel: &AtomicBool) -> Result<Overlay> {
        let docs = wire::decode_many(self.artifacts.iter().map(Vec::as_slice))
            .map_err(|_| Error::Corrupt)?;
        if docs.is_empty() {
            return Err(Error::Corrupt);
        }
        let overlay = freecg_extraction::scip::bind(files, &docs, cancel)?;
        // The compiler owns covered call sites. The import resolver still needs
        // its bindings, and uncovered files must retain their usual resolution.
        for path in overlay.hashes.keys() {
            let file = files.get_mut(path).ok_or(Error::Corrupt)?;
            retain_imports(file)?;
        }
        Ok(overlay)
    }
}

pub(super) fn persist(db: &Connection, overlay: &Overlay, cancel: &AtomicBool) -> Result<()> {
    for (path, digest) in &overlay.hashes {
        check(cancel)?;
        if db
            .prepare_cached("UPDATE files SET scip_doc_hash=? WHERE path=?")
            .map_err(storage)?
            .execute(params![digest, path])
            .map_err(storage)?
            != 1
        {
            return Err(Error::Corrupt);
        }
    }
    let mut links = layout::Links::new(db).map_err(storage)?;
    for e in &overlay.edges {
        check(cancel)?;
        let number = |id| (layout::node(db, id).map_err(storage)?).ok_or(Error::Corrupt);
        links
            .add_new(&layout::Link {
                source: number(&e.source)?,
                target: number(&e.target)?,
                kind: &e.kind,
                line: e.line,
                column: e.column,
                metadata: e.metadata.as_deref(),
                provenance: e.provenance.as_deref(),
            })
            .map_err(storage)?;
    }
    for (symbol, d) in &overlay.definitions {
        check(cancel)?;
        db.prepare_cached(
            "INSERT INTO scip_defs(file_path,symbol_full,node_id,kind) VALUES(?,?,?,?)",
        )
        .map_err(storage)?
        .execute(params![d.path, symbol, d.id, d.kind])
        .map_err(storage)?;
    }
    for ((path, symbol, kind), ext) in &overlay.external {
        check(cancel)?;
        db.prepare_cached("INSERT INTO scip_ext_refs(file_path,symbol_full,node_id,edge_kind,first_line,occ_count) VALUES(?,?,?,?,?,?)").map_err(storage)?
 .execute(params![path,symbol,ext.id,kind,ext.first_line,ext.count]).map_err(storage)?;
    }
    Ok(())
}

/// Drop the references that the compiler answers. It knows nothing of the routes of a web
/// framework, so what those refer to stays.
pub(super) fn retain_imports(file: &mut Facts) -> Result<()> {
    let nodes = file["nodes"].as_array().ok_or(Error::Corrupt)?;
    let routes: HashSet<String> = nodes
        .iter()
        .filter(|n| n["kind"] == "route")
        .filter_map(|n| Some(n["id"].as_str()?.to_owned()))
        .collect();
    let keep = |site: &Facts| {
        matches!(site["referenceKind"].as_str(), Some("imports" | "exports"))
            || (site["fromNodeId"].as_str()).is_some_and(|from| routes.contains(from))
    };
    file["unresolvedReferences"]
        .as_array_mut()
        .ok_or(Error::Corrupt)?
        .retain(keep);
    if let Some(uses) = file["uses"].as_array_mut() {
        uses.retain(keep);
    }
    Ok(())
}
