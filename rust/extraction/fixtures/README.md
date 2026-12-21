# Goal 10 extraction cases

Use an isolated Git repository per replay. Copy the contents of initial/ directly
to its root, preserving bytes. Keep the checker and exports outside that repo.
Use the same CLI, environment and export function as Goal 01 (baseline/replay.py).
That script runs its own benchmark at import time. Reuse the export logic in
the integration harness without importing the script.

1. Run index -q and export initial.
2. Delete old.ts, rename move.luau to moved.luau, then copy edits/ over the
   repository root. Leave caller.ts untouched to exercise inbound edge refresh.
   Run sync and export sync.
3. Copy just the edited sources into a new Git repository. Run index -q and
   export fresh. The sources(edited) helper in check.py returns the expected
   destination names and source paths for either snapshot.
4. From this directory run the following with the three actual export paths.

    python -B check.py initial.json.gz sync.json.gz fresh.json.gz

Plain UTF-8 JSON also works. Supply all four normalized tables with Goal 01
row sorting and timestamp/ID exclusions. The checker exits nonzero on a failed
expectation. It compares all sync and fresh rows, including unresolved references.

## Expected semantics

- Both Luau requires preserve their spelling and resolve to math.luau.
- Computed key calls in both dispatch functions have no static call target.
  The functions must survive. Missing versus unresolved dynamic references
  are allowed here. Compare reference exports for that distinction.
- The intact function preceding each intentional syntax error survives.
  Diagnostic text and parser recovery beyond that declaration are unspecified.
- Lines start at one and columns count UTF-16 code units from zero. The label
  includes accented text, a BMP symbol and a surrogate pair. The TypeScript
  function ends at column 74 and calls target at 53 and 63. Luau calls double
  at 29 and 43. After sync only column 29 on line 3 remains.
- File hashes, shifted target declaration, added/deleted symbols, moved file,
  call ownership, edge multiplicity and dangling endpoints are checked.

These are semantic expectations pending reference replay. Investigate any
differences before treating them as a Rust regression. Full sync/fresh equality
within one implementation alone does not establish cross-implementation parity.
