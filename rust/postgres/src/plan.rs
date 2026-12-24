// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! Incremental publication planner (pure, no DB or transport).
//!
//! Reference: SpannerCG's `src/db/spanner-push.ts` (fingerprint diff + changed/removed
//! sets) and `src/db/spanner-hydrate.ts` (stateless change detection against a
//! pulled inventory). This module is the transport-free core of that push:
//! given a trusted per-repo manifest and the last published state, it computes
//! the safe publication sets for the next revision.
//!
//! Safety properties:
//! - Stale update rejection: a manifest whose `expected_revision` does not
//!   equal the published revision is rejected, never planned.
//! - Idempotence: planning is a pure function of (state, manifest); applying a
//!   plan and re-planning the same manifest against the new revision yields an
//!   empty plan.
//! - All output sets are sorted and duplicate-free.

use std::collections::{BTreeMap, BTreeSet};

/// One file in the trusted manifest. `fingerprint` is the opaque composite of
/// content hash, extractor version, and SCIP doc hash (composed by the caller
/// exactly like `computeFingerprint` in spanner-push.ts; this module only
/// compares fingerprints, it never hashes). `dependencies` are the repo paths
/// this file's resolution depends on.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManifestFile {
    pub path: String,
    pub fingerprint: String,
    pub dependencies: Vec<String>,
}

/// Trusted per-repo input for one publication attempt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    pub repo: String,
    /// Revision the manifest believes is currently published. Must match the
    /// published state exactly, otherwise the update is stale.
    pub expected_revision: u64,
    /// Revision this manifest would publish. Must advance past expected.
    pub next_revision: u64,
    pub files: Vec<ManifestFile>,
}

/// The last published state of a repo: its revision and path -> fingerprint.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishedState {
    pub repo: String,
    pub last: Option<Manifest>,
    pub revision: u64,
    pub files: BTreeMap<String, String>,
}

/// The safe publication sets for one revision. `changed` files get their
/// remote rows deleted and re-pushed; `deleted` files get their remote rows
/// deleted; `reresolve` lists UNCHANGED files whose dependencies were affected
/// and whose cross-file links must be re-resolved; `unchanged` counts the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub next_revision: u64,
    pub changed: Vec<String>,
    pub deleted: Vec<String>,
    pub reresolve: Vec<String>,
    pub unchanged: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    WrongRepository,
    /// Manifest expected a different revision than the published state.
    StaleRevision {
        expected: u64,
        published: u64,
    },
    /// `next_revision` must strictly advance past `expected_revision`.
    NonAdvancingRevision {
        expected: u64,
        next: u64,
    },
    /// The manifest lists the same path twice.
    DuplicatePath(String),
}

/// Compute the publication plan for `manifest` against `state`.
///
/// Fails with `StaleRevision` when the manifest's expected revision does not
/// match the published revision, so a stale update is rejected before any set
/// is produced.
pub fn plan(state: &PublishedState, manifest: &Manifest) -> Result<Plan, PlanError> {
    if manifest.repo.is_empty() || manifest.repo != state.repo {
        return Err(PlanError::WrongRepository);
    }
    if state.revision == manifest.next_revision && state.last.as_ref() == Some(manifest) {
        return Ok(Plan {
            next_revision: state.revision,
            unchanged: state.files.len(),
            ..Plan::default()
        });
    }
    if manifest.expected_revision != state.revision {
        return Err(PlanError::StaleRevision {
            expected: manifest.expected_revision,
            published: state.revision,
        });
    }
    if manifest.next_revision <= manifest.expected_revision {
        return Err(PlanError::NonAdvancingRevision {
            expected: manifest.expected_revision,
            next: manifest.next_revision,
        });
    }

    let mut local: BTreeMap<&str, &ManifestFile> = BTreeMap::new();
    for f in &manifest.files {
        if local.insert(f.path.as_str(), f).is_some() {
            return Err(PlanError::DuplicatePath(f.path.clone()));
        }
    }

    // Changed: no published row, or a fingerprint that differs (covers content,
    // extractor upgrade, and SCIP regeneration - see computeFingerprint).
    let changed: BTreeSet<&str> = manifest
        .files
        .iter()
        .filter(|f| match state.files.get(&f.path) {
            Some(fp) => fp != &f.fingerprint,
            None => true,
        })
        .map(|f| f.path.as_str())
        .collect();

    // Deleted: published rows with no manifest entry.
    let deleted: BTreeSet<&str> = state
        .files
        .keys()
        .map(String::as_str)
        .filter(|p| !local.contains_key(p))
        .collect();

    // Re-resolve: unchanged files whose dependency closure touches an affected
    // file. Propagated transitively through unchanged files only - a changed
    // file is re-pushed wholesale, so its own dependents are handled by the
    // push's incoming-edge restore, not by this set.
    let affected: BTreeSet<&str> = changed
        .iter()
        .copied()
        .chain(deleted.iter().copied())
        .collect();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for f in &manifest.files {
        for d in &f.dependencies {
            dependents
                .entry(d.as_str())
                .or_default()
                .push(f.path.as_str());
        }
    }
    // An import may disappear from the new dependency list after deletion.
    if let Some(old) = &state.last {
        for f in &old.files {
            if local.contains_key(f.path.as_str()) {
                for d in &f.dependencies {
                    dependents
                        .entry(d.as_str())
                        .or_default()
                        .push(f.path.as_str());
                }
            }
        }
    }
    let mut reresolve: BTreeSet<&str> = BTreeSet::new();
    let mut queue: Vec<&str> = affected.iter().copied().collect();
    while let Some(p) = queue.pop() {
        if let Some(deps) = dependents.get(p) {
            for f in deps {
                if !changed.contains(f) && reresolve.insert(f) {
                    queue.push(f);
                }
            }
        }
    }

    Ok(Plan {
        next_revision: manifest.next_revision,
        unchanged: manifest.files.len() - changed.len() - reresolve.len(),
        changed: changed.into_iter().map(str::to_owned).collect(),
        deleted: deleted.into_iter().map(str::to_owned).collect(),
        reresolve: reresolve.into_iter().map(str::to_owned).collect(),
    })
}

/// Apply a manifest to the published state, producing the next state. Pure:
/// no database, no transport. Re-runs the same stale-revision gate as `plan`,
/// so a stale manifest can never advance the published revision.
pub fn apply(state: &PublishedState, manifest: &Manifest) -> Result<PublishedState, PlanError> {
    plan(state, manifest)?;
    Ok(PublishedState {
        repo: manifest.repo.clone(),
        last: Some(manifest.clone()),
        revision: manifest.next_revision,
        files: manifest
            .files
            .iter()
            .map(|f| (f.path.clone(), f.fingerprint.clone()))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, fingerprint: &str, dependencies: &[&str]) -> ManifestFile {
        ManifestFile {
            path: path.to_owned(),
            fingerprint: fingerprint.to_owned(),
            dependencies: dependencies.iter().map(|&d| d.to_owned()).collect(),
        }
    }

    fn manifest(expected: u64, next: u64, files: Vec<ManifestFile>) -> Manifest {
        Manifest {
            repo: "repo".to_owned(),
            expected_revision: expected,
            next_revision: next,
            files,
        }
    }

    fn state(revision: u64, files: &[(&str, &str)]) -> PublishedState {
        PublishedState {
            repo: "repo".into(),
            last: None,
            revision,
            files: files
                .iter()
                .map(|(p, fp)| (p.to_string(), fp.to_string()))
                .collect(),
        }
    }

    #[test]
    fn fresh_publish_marks_everything_changed() {
        let m = manifest(0, 1, vec![file("a.ts", "fa", &[]), file("b.ts", "fb", &[])]);
        let p = plan(&state(0, &[]), &m).unwrap();
        assert_eq!(p.changed, vec!["a.ts", "b.ts"]);
        assert!(p.deleted.is_empty());
        assert!(p.reresolve.is_empty());
        assert_eq!(p.unchanged, 0);
        assert_eq!(p.next_revision, 1);
    }

    #[test]
    fn incremental_diff_only_flags_fingerprint_changes() {
        let s = state(3, &[("a.ts", "fa"), ("b.ts", "fb"), ("c.ts", "fc")]);
        let m = manifest(
            3,
            4,
            vec![
                file("a.ts", "fa", &[]),
                file("b.ts", "fb2", &[]),
                file("c.ts", "fc", &[]),
            ],
        );
        let p = plan(&s, &m).unwrap();
        assert_eq!(p.changed, vec!["b.ts"]);
        assert!(p.deleted.is_empty());
        assert_eq!(p.unchanged, 2);
    }

    #[test]
    fn deleted_are_published_paths_missing_from_manifest() {
        let s = state(1, &[("a.ts", "fa"), ("gone.ts", "fg")]);
        let m = manifest(1, 2, vec![file("a.ts", "fa", &[])]);
        let p = plan(&s, &m).unwrap();
        assert!(p.changed.is_empty());
        assert_eq!(p.deleted, vec!["gone.ts"]);
        assert_eq!(p.unchanged, 1);
    }

    #[test]
    fn reresolve_covers_unchanged_dependents_of_affected_files_transitively() {
        let s = state(
            1,
            &[
                ("lib.ts", "fl"),
                ("mid.ts", "fm"),
                ("app.ts", "fa"),
                ("solo.ts", "fs"),
            ],
        );
        let m = manifest(
            1,
            2,
            vec![
                file("lib.ts", "fl2", &[]),          // changed
                file("mid.ts", "fm", &["lib.ts"]),   // unchanged, direct dependent
                file("app.ts", "fa", &["mid.ts"]),   // unchanged, transitive dependent
                file("solo.ts", "fs", &["solo.ts"]), // unchanged, unaffected
            ],
        );
        let p = plan(&s, &m).unwrap();
        assert_eq!(p.changed, vec!["lib.ts"]);
        assert_eq!(p.reresolve, vec!["app.ts", "mid.ts"]);
        assert_eq!(p.unchanged, 1); // solo.ts
    }

    #[test]
    fn reresolve_includes_unchanged_dependents_of_deleted_files() {
        let s = state(1, &[("gone.ts", "fg"), ("user.ts", "fu")]);
        let m = manifest(1, 2, vec![file("user.ts", "fu", &["gone.ts"])]);
        let p = plan(&s, &m).unwrap();
        assert_eq!(p.deleted, vec!["gone.ts"]);
        assert_eq!(p.reresolve, vec!["user.ts"]);
        assert_eq!(p.unchanged, 0);
    }

    #[test]
    fn stale_update_is_rejected() {
        let s = state(5, &[("a.ts", "fa")]);
        let m = manifest(4, 6, vec![file("a.ts", "fa2", &[])]);
        assert_eq!(
            plan(&s, &m),
            Err(PlanError::StaleRevision {
                expected: 4,
                published: 5
            })
        );
        assert!(apply(&s, &m).is_err());
    }

    #[test]
    fn non_advancing_revision_is_rejected() {
        let s = state(2, &[]);
        let m = manifest(2, 2, vec![]);
        assert_eq!(
            plan(&s, &m),
            Err(PlanError::NonAdvancingRevision {
                expected: 2,
                next: 2
            })
        );
    }

    #[test]
    fn duplicate_manifest_path_is_rejected() {
        let m = manifest(
            0,
            1,
            vec![file("a.ts", "fa", &[]), file("a.ts", "fa2", &[])],
        );
        assert_eq!(
            plan(&state(0, &[]), &m),
            Err(PlanError::DuplicatePath("a.ts".to_owned()))
        );
    }

    #[test]
    fn planning_is_deterministic_and_idempotent_after_apply() {
        let s = state(1, &[("a.ts", "fa"), ("b.ts", "fb")]);
        let m = manifest(
            1,
            2,
            vec![file("a.ts", "fa2", &[]), file("b.ts", "fb", &["a.ts"])],
        );
        let p1 = plan(&s, &m).unwrap();
        let p2 = plan(&s, &m).unwrap();
        assert_eq!(p1, p2);

        let next = apply(&s, &m).unwrap();
        assert_eq!(next.revision, 2);
        // Re-planning the same manifest against the new revision is a no-op.
        let again = plan(&next, &manifest(2, 3, m.files.clone())).unwrap();
        assert!(again.changed.is_empty());
        assert!(again.deleted.is_empty());
        assert!(again.reresolve.is_empty());
        assert_eq!(again.unchanged, 2);
        assert_eq!(apply(&next, &m).unwrap(), next);
        assert!(plan(&next, &m).unwrap().changed.is_empty());
        let mut conflict = m.clone();
        conflict.files.clear();
        assert!(matches!(
            apply(&next, &conflict),
            Err(PlanError::StaleRevision { .. })
        ));
        conflict.repo = "other".into();
        assert_eq!(plan(&next, &conflict), Err(PlanError::WrongRepository));
        let deletion = manifest(2, 3, vec![file("b.ts", "fb", &[])]);
        assert_eq!(plan(&next, &deletion).unwrap().reresolve, ["b.ts"]);
    }

    #[test]
    fn empty_manifest_deletes_everything() {
        let s = state(1, &[("a.ts", "fa"), ("b.ts", "fb")]);
        let p = plan(&s, &manifest(1, 2, vec![])).unwrap();
        assert_eq!(p.deleted, vec!["a.ts", "b.ts"]);
        assert_eq!(p.unchanged, 0);
    }
}
