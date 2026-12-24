// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Where published graphs are: files in a directory, or PostgreSQL.
use crate::files::{FileReader, FileStore};
use freecg_contracts::{Direction, Edge, Id, Node, Reader, Result, Search, View};
use freecg_postgres::{connect::Database, GraphFile, PgReader, PgStore};
use std::{path::PathBuf, sync::atomic::AtomicBool};

/// The setting that was given: a directory, or a PostgreSQL connection.
pub enum Place {
    Files(PathBuf),
    Postgres(String),
}

/// `FREECG_STORE`, or the variable with a PostgreSQL connection. Both or none
/// of them is a mistake, so nobody publishes to one and reads the other.
pub fn place(postgres: &str) -> std::result::Result<Place, String> {
    match (std::env::var_os("FREECG_STORE"), std::env::var(postgres)) {
        (Some(folder), Err(_)) => Ok(Place::Files(folder.into())),
        (None, Ok(config)) => Ok(Place::Postgres(config)),
        (None, Err(_)) => Err(format!(
            "set FREECG_STORE to a directory, or {postgres} to use PostgreSQL"
        )),
        (Some(_), Ok(_)) => Err(format!("set FREECG_STORE or {postgres}, not both")),
    }
}

/// The database of a connection string. FREECG_DATABASE_CA can name a PEM file
/// with the authority of its certificate.
pub fn database(text: &str) -> std::result::Result<Database, String> {
    let authorities = std::env::var_os("FREECG_DATABASE_CA").map(PathBuf::from);
    Database::parse(text, authorities.as_deref())
}

#[derive(Clone)]
pub enum TeamStore {
    Files(FileStore),
    Postgres(PgStore),
}

impl TeamStore {
    pub fn discover(&self, allowed: &[String]) -> Result<Vec<(View, i64)>> {
        match self {
            Self::Files(store) => store.discover(allowed),
            Self::Postgres(store) => store.discover(allowed),
        }
    }

    pub fn pin(&self, view: View) -> Result<TeamReader> {
        match self {
            Self::Files(store) => store.pin(view).map(TeamReader::Files),
            Self::Postgres(store) => store.pin(view).map(TeamReader::Postgres),
        }
    }
}

#[derive(Clone)]
pub enum TeamReader {
    Files(FileReader),
    Postgres(PgReader),
}

/// The same call for both.
macro_rules! both {
    ($self:ident, $r:ident => $call:expr) => {
        match $self {
            TeamReader::Files($r) => $call,
            TeamReader::Postgres($r) => $call,
        }
    };
}

impl TeamReader {
    pub fn published(&self) -> i64 {
        both!(self, r => r.published())
    }
    pub fn ids(&self, cancel: &AtomicBool) -> Result<Vec<Id>> {
        both!(self, r => r.ids(cancel))
    }
    pub fn source_hash(&self, path: &str) -> Result<Option<String>> {
        both!(self, r => r.source_hash(path))
    }
    pub fn graph_files(&self) -> Result<Vec<GraphFile>> {
        both!(self, r => r.graph_files())
    }
    /// Fails if there are more edges than this.
    pub fn bounded_edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
        limit: usize,
    ) -> Result<Vec<Vec<Edge>>> {
        both!(self, r => r.bounded_edges(ids, direction, cancel, limit))
    }
}

impl Reader for TeamReader {
    fn view(&self) -> &View {
        both!(self, r => r.view())
    }
    fn nodes(&self, ids: &[Id], cancel: &AtomicBool) -> Result<Vec<Option<Node>>> {
        both!(self, r => r.nodes(ids, cancel))
    }
    fn edges(
        &self,
        ids: &[Id],
        direction: Direction,
        cancel: &AtomicBool,
    ) -> Result<Vec<Vec<Edge>>> {
        both!(self, r => r.edges(ids, direction, cancel))
    }
}

impl Search for TeamReader {
    fn search(&self, view: &View, query: &str, limit: usize) -> Result<Vec<(Id, f64)>> {
        both!(self, r => r.search(view, query, limit))
    }
}
