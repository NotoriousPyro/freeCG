# Publication parity cases

Static comparison of SpannerCG's src/db/spanner-push.ts and src/db/spanner-hydrate.ts
with rust/postgres/src/plan.rs. This matrix describes the pure planner.
For the integrated PostgreSQL checks see rust/postgres/examples/check.rs.
The TypeScript Spanner deployment has not been exercised here.

## Test matrix

| ID | Counterexample fixture | Upstream outcome (spanner-push.ts / spanner-hydrate.ts) | Rust planner outcome (publish mod, plan.rs) | Astra expected assertion | Verdict |
|----|------------------------|----------------------------------------------------------|----------------------------------------------|--------------------------|---------|
| P-01 Fresh push, empty database | state rev 0, files {}; manifest 0 to 1 with a.ts fp=fa, b.ts fp=fb | First push to empty DB: everything changed; delete/restore steps are no-ops; nodes pre-split | changed=[a.ts,b.ts], deleted=[], reresolve=[], unchanged=0 | plan equals that; apply advances revision to 1 | Match |
| P-02 Content-only change | state rev 3 {a.ts:fa, b.ts:fb, c.ts:fc}; manifest 3 to 4 with b.ts fp=fb2 | computePushDiff: changed=[b.ts] via composite fingerprint mismatch; unchanged=2 | changed=[b.ts], deleted=[], reresolve=[], unchanged=2 | as left | Match |
| P-03 SCIP regeneration, content identical | state {x.ts: fp=sha256(c,NUL,v,NUL,s1)}; manifest next rev with fp=sha256(c,NUL,v,NUL,s2), same content bytes c | scip_doc_hash is a fingerprint input, so x.ts is re-pushed with zero content change | changed=[x.ts] only if the caller composes fp exactly like computeFingerprint (sha256(content NUL extractorVersion NUL scipDocHash)); the planner compares opaque fingerprints and never sees the SCIP hash itself | changed=[x.ts]; also assert a content-only fingerprint would wrongly report unchanged | Match, conditional on caller composition (by design) |
| P-04 Extractor upgrade | package.json version bump changes the fingerprint of every file | Whole-repo re-push; version is a fingerprint input | changed = every manifest file whose fp differs | changed = all files | Match |
| P-05 Deletion | state {a.ts:fa, gone.ts:fg}; manifest 1 to 2 with a.ts only | removed=[gone.ts]; deleteFiles cascades outgoing edges and cleans incoming cross-file edges into doomed nodes; filesDeleted reports removed-from-disk only | deleted=[gone.ts], changed=[], unchanged=1 | as left | Match |
| P-06 Deletion with dependent (deletion x unresolved) | state {gone.ts:fg, user.ts:fu}; manifest {user.ts:fu, dependencies=[gone.ts]} | user.ts references to gone.ts become unresolved/failed and enter the retry queue; push re-resolves user.ts only via the dirty set | deleted=[gone.ts], reresolve=[user.ts], unchanged=0 | as left | Planner stronger: explicit reresolve of dependents of deleted files |
| P-07 Unresolved refs ride the bundle | changed file f.ts has pending AND failed unresolved_refs rows | loadFileRefs copies pending and failed rows (ORDER BY id) into the push bundle | ManifestFile has no ref field; refs move only with a changed file | no planner assertion possible; refs re-pushed iff the file is changed | Match by scoping: planner diffs files, not refs |
| P-08 Unresolved retry, task 1240 | added def.ts defines name foo; unchanged caller.ts has a failed ref with tail foo but dependencies do NOT list def.ts | hydrate pulls getFailedRefsByTails([foo]) plus the from-node, so caller.ts reconnects without being re-extracted | reresolve=[] because there is no dependency edge caller.ts to def.ts | reresolve contains caller.ts only if the manifest declares the previously unresolved path as a dependency | GAP unless dependencies include unresolved paths |
| P-09 SCIP-verified overrides | nodes of a changed file source verified override edges | hydrate pulls streamVerifiedOverridesBySourceIds(pulled node ids) last, write-on-arrival | No edge model in the planner | out of planner scope; assert override re-synthesis stays in the sync layer | Out of scope, documented |
| P-10 Re-binding dirty-set analogue | sync re-binding rewrote edges of unchanged b.ts; fp(b.ts) unchanged; dependencies of b.ts = [] | push_dirty_files metadata folds b.ts into allChanged, so its remote rows are fully re-pushed | b.ts appears in neither changed nor reresolve | changed/reresolve include b.ts only if some dependency of b.ts is affected | GAP covered only by the dependency contract; the planner has no metadata dirty-set input |
| P-11 Stale revision (concurrent publish) | state rev 5; manifest expected=4, next=6 | No revision CAS upstream; concurrent pushes interleave (fence per slab plus takeover healing, registry section 4.3) | Err(StaleRevision{expected:4, published:5}); apply() also errors and leaves state untouched | plan and apply both return the error | Planner stronger by design |
| P-12 Idempotence after apply | apply(state, m), then re-plan the same m; also plan(next, manifest expected=2 next=3 with identical files) | Upsert/deleteRows mutations are idempotent; a no-op push only stamps metadata | Early branch (revision==next_revision and last==Some(m)) returns an empty plan; the second form returns changed/deleted/reresolve all empty, unchanged=2 | both plans empty; apply idempotent | Match, but requires durable last; a reconstructed state without last yields StaleRevision instead (migration 002 stores the receipt) |
| P-13 Non-advancing revision | expected=2, next=2 | n/a upstream | Err(NonAdvancingRevision{expected:2, next:2}) | error returned | Planner-only guard |
| P-14 Duplicate manifest path | a.ts listed twice in one manifest | SQLite files.path is unique; the TS Map dedupes silently, last wins | Err(DuplicatePath("a.ts")) | error returned | Planner stricter, safe |
| P-15 Wrong repository | manifest.repo != state.repo, or repo empty | Store is one database per project; cross-repo access is impossible upstream | Err(WrongRepository) | error returned | Match conceptually |
| P-16 unchanged accounting | P-06 fixture | upstream unchanged counts files not re-pushed (user.ts counts as unchanged there) | unchanged excludes reresolve: unchanged=0, reresolve=[user.ts] | assert reresolve is reported separately from unchanged | Different accounting, both per their own contract |

## Integration limits

The writer also compares resolved graph rows for each file, so changed edges
can invalidate a file outside the manifest dependency closure. It transfers
all unresolved and SCIP records. It still requires an already resolved input
graph. Finding newly resolvable failed references and synthesizing verified
overrides from raw SCIP input remain resolver responsibilities.
