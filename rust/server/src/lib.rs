// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

pub mod bodies;
pub mod files;
pub mod policy;
pub mod publish;
pub mod store;
/// Scope source blobs to a single authorized repository and publication.
/// No client-supplied path component reaches the filesystem.
pub fn body_key(repository: &str, generation: u64, hash: &str) -> String {
    use sha2::{Digest, Sha256};
    let encoded = serde_json::json!([repository, generation, hash]).to_string();
    format!("{:x}", Sha256::digest(encoded))
}
