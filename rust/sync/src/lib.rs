// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use freecg_contracts::{Edge, Error, Node, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
pub mod apply;
pub mod client;
pub mod export;
pub const VERSION: u32 = 1;
pub const CHUNK: usize = 32768;
pub const MAX_BYTES: usize = 64 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FileGraph {
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scip_doc_hash: Option<String>,
    pub language: String,
    pub size: u64,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub repository: String,
    pub generation: u64,
    pub files: BTreeMap<String, FileGraph>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stamp {
    pub generation: u64,
    pub digest: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub repository: String,
    pub base: Option<Stamp>,
    pub target: Stamp,
    pub bytes: usize,
    pub checksum: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub changed: BTreeMap<String, FileGraph>,
    pub removed: Vec<String>,
}
pub fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
impl Snapshot {
    pub fn stamp(&self) -> Result<Stamp> {
        let data = serde_json::to_vec(self).map_err(|_| Error::Corrupt)?;
        if data.len() > MAX_BYTES {
            return Err(Error::Unsupported);
        }
        Ok(Stamp {
            generation: self.generation,
            digest: hash(&data),
        })
    }
}
