// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::value::Value;
use serde::ser::{Serialize, SerializeMap, Serializer};
use std::sync::Arc;

/// One edge in the shape of the decoder. Missing fields are null.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub source: Value,
    pub target: Value,
    pub line: Value,
    pub column: Value,
    pub how: Arc<How>,
}

/// What many links of a file have in common, so that they share it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct How {
    pub kind: Value,
    pub metadata: Value,
    pub provenance: Value,
}

impl std::ops::Deref for Link {
    type Target = How;
    fn deref(&self) -> &How {
        &self.how
    }
}

const KEYS: [&str; 7] = [
    "source",
    "target",
    "kind",
    "line",
    "column",
    "metadata",
    "provenance",
];

impl From<Value> for Link {
    fn from(mut edge: Value) -> Self {
        let [source, target, kind, line, column, metadata, provenance] = KEYS.map(|key| {
            edge.as_object_mut()
                .and_then(|edge| edge.get_mut(key))
                .map(std::mem::take)
                .unwrap_or_default()
        });
        Self {
            source,
            target,
            line,
            column,
            how: Arc::new(How {
                kind,
                metadata,
                provenance,
            }),
        }
    }
}

impl std::ops::Index<&str> for Link {
    type Output = Value;
    fn index(&self, key: &str) -> &Value {
        match key {
            "source" => &self.source,
            "target" => &self.target,
            "kind" => &self.kind,
            "line" => &self.line,
            "column" => &self.column,
            "metadata" => &self.metadata,
            "provenance" => &self.provenance,
            _ => &Value::Null,
        }
    }
}

impl Serialize for Link {
    fn serialize<S: Serializer>(&self, out: S) -> Result<S::Ok, S::Error> {
        let mut map = out.serialize_map(None)?;
        for key in KEYS {
            if !self[key].is_null() {
                map.serialize_entry(key, &self[key])?;
            }
        }
        map.end()
    }
}
