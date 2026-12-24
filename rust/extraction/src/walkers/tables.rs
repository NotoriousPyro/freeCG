// Copyright 2026 Google LLC
// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! What a walker finds in one file: nodes, edges and references.
//!
//! All texts of a file are in one string, the arena. A row holds where each of its texts starts
//! and how long it is.

pub const NONE: u32 = u32::MAX;

pub const NODE_KINDS: [&str; 22] = [
    "file",
    "module",
    "class",
    "struct",
    "interface",
    "trait",
    "protocol",
    "function",
    "method",
    "property",
    "field",
    "variable",
    "constant",
    "enum",
    "enum_member",
    "type_alias",
    "namespace",
    "parameter",
    "import",
    "export",
    "route",
    "component",
];

pub const EDGE_KINDS: [&str; 12] = [
    "contains",
    "calls",
    "imports",
    "exports",
    "extends",
    "implements",
    "references",
    "type_of",
    "returns",
    "instantiates",
    "overrides",
    "decorates",
];

/// The kind of a reference to a function as a value. It has no place in `EDGE_KINDS`.
pub const FUNCTION_REF_CODE: u8 = 200;

pub const VISIBILITIES: [&str; 5] = ["", "public", "private", "protected", "internal"];
pub const PROVENANCES: [&str; 4] = ["", "tree-sitter", "scip", "heuristic"];

pub fn node_kind_index(kind: &str) -> Option<u8> {
    NODE_KINDS.iter().position(|k| *k == kind).map(|i| i as u8)
}

pub fn edge_kind_index(kind: &str) -> Option<u8> {
    EDGE_KINDS.iter().position(|k| *k == kind).map(|i| i as u8)
}

/// Start and length in the arena. `NONE_STR` is a text that is absent.
pub type StrRef = (u32, u32);
pub const NONE_STR: StrRef = (NONE, 0);

#[derive(Default)]
pub struct Arena(String);

impl Arena {
    pub fn put(&mut self, s: &str) -> StrRef {
        let start = self.0.len() as u32;
        self.0.push_str(s);
        (start, s.len() as u32)
    }

    pub fn put_opt(&mut self, s: Option<&str>) -> StrRef {
        s.map_or(NONE_STR, |s| self.put(s))
    }

    /// The items with NUL between them. An empty list is absent.
    pub fn put_list(&mut self, items: &[String]) -> StrRef {
        if items.is_empty() {
            return NONE_STR;
        }
        self.put(&items.join("\0"))
    }

    pub fn get(&self, (start, len): StrRef) -> Option<&str> {
        (start != NONE).then(|| &self.0[start as usize..start as usize + len as usize])
    }
}

/// Tri-state booleans packed as (present, value) bit pairs.
#[derive(Default, Clone, Copy)]
pub struct BoolFlags(pub u16);

impl BoolFlags {
    pub fn set(&mut self, pair: u16, value: bool) {
        self.0 |= 1 << (pair * 2);
        if value {
            self.0 |= 1 << (pair * 2 + 1);
        }
    }

    pub fn get(self, pair: u16) -> Option<bool> {
        let bits = self.0 >> (pair * 2);
        (bits & 1 != 0).then_some(bits & 2 != 0)
    }
}

pub const FLAG_IS_EXPORTED: u16 = 0;
pub const FLAG_IS_ASYNC: u16 = 1;
pub const FLAG_IS_STATIC: u16 = 2;
pub const FLAG_IS_ABSTRACT: u16 = 3;

#[derive(Clone, Copy)]
pub struct NodeRow {
    pub kind: u8,
    /// Index in `VISIBILITIES`.
    pub visibility: u8,
    pub flags: BoolFlags,
    pub start_line: u32,
    pub end_line: u32,
    pub start_column: u32,
    pub end_column: u32,
    pub name: StrRef,
    pub qualified_name: StrRef,
    pub id: StrRef,
    pub docstring: StrRef,
    pub signature: StrRef,
    pub decorators: StrRef,
    pub type_parameters: StrRef,
    pub return_type: StrRef,
    pub extra_json: StrRef,
}

#[derive(Clone, Copy)]
pub struct EdgeRow {
    /// Index of a node of this file, or `NONE` when `source_id_str` has the end.
    pub source_idx: u32,
    pub target_idx: u32,
    pub kind: u8,
    /// Index in `PROVENANCES`.
    pub provenance: u8,
    pub line: u32,
    pub column: u32,
    pub metadata_json: StrRef,
    pub source_id_str: StrRef,
    pub target_id_str: StrRef,
}

#[derive(Clone, Copy)]
pub struct RefRow {
    pub from_idx: u32,
    pub kind: u8,
    pub line: u32,
    pub column: u32,
    pub reference_name: StrRef,
    pub candidates: StrRef,
    pub from_id_str: StrRef,
}

#[derive(Default)]
pub struct Tables {
    pub nodes: Vec<NodeRow>,
    pub edges: Vec<EdgeRow>,
    /// The flag says that the reference names its file.
    pub refs: Vec<(RefRow, bool)>,
}

impl Tables {
    /// The index of the new node, for edges and references.
    pub fn push_node(&mut self, r: &NodeRow) -> u32 {
        self.nodes.push(*r);
        self.nodes.len() as u32 - 1
    }

    pub fn push_edge(&mut self, r: &EdgeRow) {
        self.edges.push(*r);
    }

    pub fn push_ref(&mut self, r: &RefRow) {
        self.refs.push((*r, false));
    }

    pub fn push_ref_with_file(&mut self, r: &RefRow) {
        self.refs.push((*r, true));
    }
}

pub struct EmitOut {
    pub tables: Tables,
    pub arena: Arena,
}
