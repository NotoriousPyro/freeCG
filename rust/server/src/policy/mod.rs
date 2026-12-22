// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Share one Policy across the server. Construct principals only from verified
//! server identities. Use canonical repository IDs, never client path prefixes.
//! Hold a Connection until disconnect. Check every batch and cached response
//! before delivery, including the last one. Cancellation is cooperative.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Denied,
    Busy,
    Cancelled,
    Timeout,
    BudgetExceeded,
    Unavailable,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Principal(String);

impl Principal {
    /// Trust boundary for the server's authenticator. Never deserialize this
    /// value from the request body or a caller-supplied identity header.
    pub fn authenticated(id: String) -> Result<Self, Error> {
        if id.trim().is_empty() {
            return Err(Error::Denied);
        }
        Ok(Self(id))
    }
}

#[derive(Clone, Copy, Default)]
pub struct Grant {
    pub source: bool,
    pub publish: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Graph,
    Source,
    Publish,
}

pub struct Limits {
    pub connections: usize,
    pub request_bytes: usize,
    pub work: usize,
    pub rows: usize,
    pub response_bytes: usize,
    pub timeout: Duration,
}

type Repositories = BTreeMap<String, Arc<Grant>>;

pub struct Policy {
    limits: Limits,
    active: AtomicUsize,
    grants: RwLock<BTreeMap<Principal, Repositories>>,
}

impl Policy {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            active: AtomicUsize::new(0),
            grants: RwLock::new(BTreeMap::new()),
        }
    }

    /// Atomically replace one principal's entire allowlist. An empty list
    /// revokes everything. Fresh allocations invalidate even identical regrants.
    pub fn replace(
        &self,
        principal: Principal,
        repositories: BTreeMap<String, Grant>,
    ) -> Result<(), Error> {
        if repositories.keys().any(|id| id.trim().is_empty()) {
            return Err(Error::Denied);
        }
        let mut grants = self.grants.write().map_err(|_| Error::Unavailable)?;
        if repositories.is_empty() {
            grants.remove(&principal);
        } else {
            grants.insert(
                principal,
                repositories
                    .into_iter()
                    .map(|(id, grant)| (id, Arc::new(grant)))
                    .collect(),
            );
        }
        Ok(())
    }

    pub fn connect(&self, principal: Principal) -> Result<Connection<'_>, Error> {
        self.active
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < self.limits.connections).then(|| n + 1)
            })
            .map_err(|_| Error::Busy)?;
        Ok(Connection {
            policy: self,
            principal,
        })
    }
}

pub struct Connection<'a> {
    policy: &'a Policy,
    principal: Principal,
}

impl Drop for Connection<'_> {
    fn drop(&mut self) {
        self.policy.active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Opaque cache entry. Revalidate through Connection::begin on every reuse.
#[derive(Clone)]
pub struct Scope {
    repository: String,
    access: Access,
    grant: Arc<Grant>,
}

impl Connection<'_> {
    pub fn discover(&self) -> Result<Vec<String>, Error> {
        let grants = self.policy.grants.read().map_err(|_| Error::Unavailable)?;
        Ok(grants
            .get(&self.principal)
            .into_iter()
            .flat_map(|repos| repos.keys().cloned())
            .collect())
    }

    fn grant(&self, repository: &str) -> Result<Arc<Grant>, Error> {
        let grants = self.policy.grants.read().map_err(|_| Error::Unavailable)?;
        grants
            .get(&self.principal)
            .and_then(|repos| repos.get(repository))
            .cloned()
            .ok_or(Error::Denied)
    }

    pub fn authorize(&self, repository: &str, access: Access) -> Result<Scope, Error> {
        let grant = self.grant(repository)?;
        match access {
            Access::Source if !grant.source => return Err(Error::Denied),
            Access::Publish if !grant.publish => return Err(Error::Denied),
            _ => {}
        }
        Ok(Scope {
            repository: repository.to_owned(),
            access,
            grant,
        })
    }

    /// Match the actual route and repository even on a scope cache hit.
    pub fn begin<'a>(
        &'a self,
        scope: &'a Scope,
        repository: &str,
        access: Access,
        request_bytes: usize,
        cancel: &'a AtomicBool,
    ) -> Result<Query<'a>, Error> {
        if scope.repository != repository || scope.access != access {
            return Err(Error::Denied);
        }
        let limits = &self.policy.limits;
        if request_bytes > limits.request_bytes {
            return Err(Error::BudgetExceeded);
        }
        let query = Query {
            connection: self,
            scope,
            cancel,
            started: Instant::now(),
            work: limits.work,
            rows: limits.rows,
            bytes: limits.response_bytes,
            exhausted: false,
        };
        query.check()?;
        Ok(query)
    }
}

pub struct Query<'a> {
    connection: &'a Connection<'a>,
    scope: &'a Scope,
    cancel: &'a AtomicBool,
    started: Instant,
    work: usize,
    rows: usize,
    bytes: usize,
    exhausted: bool,
}

impl Query<'_> {
    pub fn check(&self) -> Result<(), Error> {
        let current = self.connection.grant(&self.scope.repository)?;
        if !Arc::ptr_eq(&current, &self.scope.grant) {
            return Err(Error::Denied);
        }
        if self.cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if self.started.elapsed() >= self.connection.policy.limits.timeout {
            return Err(Error::Timeout);
        }
        if self.exhausted {
            return Err(Error::BudgetExceeded);
        }
        Ok(())
    }

    /// Charge work before dispatch and rows and encoded bytes before emission.
    pub fn charge(&mut self, work: usize, rows: usize, bytes: usize) -> Result<(), Error> {
        self.check()?;
        if work > self.work || rows > self.rows || bytes > self.bytes {
            self.exhausted = true;
            return Err(Error::BudgetExceeded);
        }
        self.work -= work;
        self.rows -= rows;
        self.bytes -= bytes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> Limits {
        Limits {
            connections: 2,
            request_bytes: 10,
            work: 3,
            rows: 2,
            response_bytes: 8,
            timeout: Duration::from_secs(60),
        }
    }

    fn user(id: &str) -> Principal {
        Principal::authenticated(id.into()).unwrap()
    }

    fn allow(policy: &Policy, id: &str, grant: Grant) {
        policy
            .replace(user(id), BTreeMap::from([("repo".into(), grant)]))
            .unwrap();
    }

    #[test]
    fn discovery_and_routes_are_scoped() {
        assert!(Principal::authenticated(" ".into()).is_err());
        let policy = Policy::new(limits());
        allow(&policy, "a", Grant::default());
        let a = policy.connect(user("a")).unwrap();
        let b = policy.connect(user("b")).unwrap();
        assert_eq!(a.discover().unwrap(), ["repo"]);
        assert!(b.discover().unwrap().is_empty());
        assert!(a.authorize("repo/sub", Access::Graph).is_err());
        assert!(a.authorize("repo", Access::Source).is_err());
        assert!(a.authorize("repo", Access::Publish).is_err());
        let scope = a.authorize("repo", Access::Graph).unwrap();
        let cancel = AtomicBool::new(false);
        allow(&policy, "b", Grant::default());
        for (conn, repo, access) in [
            (&b, "repo", Access::Graph),
            (&a, "other", Access::Graph),
            (&a, "repo", Access::Source),
        ] {
            assert_eq!(
                conn.begin(&scope, repo, access, 0, &cancel).err(),
                Some(Error::Denied)
            );
        }
    }

    #[test]
    fn regrant_does_not_revive_cached_or_running_access() {
        let policy = Policy::new(limits());
        let grant = Grant {
            source: true,
            publish: false,
        };
        allow(&policy, "a", grant);
        let conn = policy.connect(user("a")).unwrap();
        let scope = conn.authorize("repo", Access::Source).unwrap();
        let cancel = AtomicBool::new(false);
        let begin = || conn.begin(&scope, "repo", Access::Source, 0, &cancel);
        let query = begin().unwrap();
        policy.replace(user("a"), BTreeMap::new()).unwrap();
        assert!(conn.discover().unwrap().is_empty());
        assert_eq!(query.check(), Err(Error::Denied));
        allow(&policy, "a", grant);
        assert_eq!(begin().err(), Some(Error::Denied));
        assert_eq!(query.check(), Err(Error::Denied));
        assert!(conn.authorize("repo", Access::Source).is_ok());
    }

    #[test]
    fn cumulative_budgets_and_cancellation() {
        let policy = Policy::new(limits());
        allow(&policy, "a", Grant::default());
        let conn = policy.connect(user("a")).unwrap();
        let scope = conn.authorize("repo", Access::Graph).unwrap();
        let cancel = AtomicBool::new(false);
        let begin = |size| conn.begin(&scope, "repo", Access::Graph, size, &cancel);
        assert_eq!(begin(11).err(), Some(Error::BudgetExceeded));
        for (work, rows, bytes) in [(1, 0, 0), (0, 1, 0), (0, 0, usize::MAX)] {
            let mut query = begin(10).unwrap();
            query.charge(1, 1, 4).unwrap();
            query.charge(2, 1, 4).unwrap();
            assert_eq!(query.charge(work, rows, bytes), Err(Error::BudgetExceeded));
            assert_eq!(query.check(), Err(Error::BudgetExceeded));
        }
        let query = begin(0).unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(query.check(), Err(Error::Cancelled));
        assert_eq!(begin(0).err(), Some(Error::Cancelled));
    }

    #[test]
    fn zero_timeout_and_global_connection_cap() {
        let policy = Policy::new(Limits {
            timeout: Duration::ZERO,
            ..limits()
        });
        allow(&policy, "a", Grant::default());
        let conn = policy.connect(user("a")).unwrap();
        let scope = conn.authorize("repo", Access::Graph).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            conn.begin(&scope, "repo", Access::Graph, 0, &cancel).err(),
            Some(Error::Timeout)
        );
        let second = policy.connect(user("b")).unwrap();
        std::thread::scope(|threads| {
            threads.spawn(|| assert_eq!(policy.connect(user("c")).err(), Some(Error::Busy)));
        });
        drop(second);
        assert!(policy.connect(user("c")).is_ok());
    }
}
