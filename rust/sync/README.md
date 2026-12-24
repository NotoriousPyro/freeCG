# Goal 09 - graph sync fixture

From the repo root, prepare the disposable Windows PostgreSQL
installation described in ../postgres/README.md. Reapply ../server/reader.sql
for the files.language and files.scip_doc_hash grants.

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-postgres --example check
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-server -p freecg-sync -p freecg-cli --all-features --bins
cargo test --manifest-path rust/Cargo.toml --release --locked -p freecg-sync --all-features
node rust/postgres/test.cjs --restart --rust --server --ingest --sync --sync-report
```

The last command starts and stops a disposable PostgreSQL cluster and loopback
server. The test replays both approved publications by changing only the
disposable database's visible pointer. The graph reader has no write grant.
A TCP proxy drops the second delta chunk, then alters it on retry. The test
rejects both transfers, revokes access, reads the previous graph in another
process and resumes after reauthorization. It verifies a private edit and
untracked function across the base change, cached overlay reuse, rollback
and a full download without a base. It compares nodes, edges and files to
fresh TypeScript indexes, saved in baseline/saved, excluding timestamps and surrogate edge IDs.
The test also reproduces native rejection of malformed private TypeScript,
recovers the file with the fallback extractor (its answer is saved), restarts and checks
native isolation before replacing it with a valid private edit. See
../extraction/README.md for opt-in fallback. The committed graph remains
readable separately.

## Local use

The [freecg CLI](../cli/README.md#server-and-offline-use) offers the same operations and queries the result. The commands below
remain for tests and inspection.

Use the service described in ../server/README.md. This program only reaches
one on loopback. The freecg command also reaches others, with TLS. Supply FREECG_TOKEN in the client environment.
Use a trusted private cache directory outside Git, dedicated to one server
and principal. The repository argument and generation come from list.

```text
freecg-sync fetch CACHE REPOSITORY PORT GENERATION
freecg-sync refresh CACHE REPOSITORY PORT GENERATION
freecg-sync offline CACHE REPOSITORY [CHECKOUT]
freecg-sync rollback CACHE REPOSITORY
```

Fetch asks for a delta from the verified active stamp. Refresh forces a full
download. Retry fetch after an interruption. The server pins the visible
generation and checks graph permission on each frame. A changed generation
requires rediscovery. The client rechecks the manifest before switching
the SQLite pointer under a write transaction. A concurrent change aborts
activation. Rollback swaps the last two local heads. Offline opens a verified
immutable SQLite file, optionally rebasing a private TS, TSX, JS, JSX or Luau overlay
with the native feature. Only offline accepts a checkout path. Requests carry
repository, generation, committed stamp and chunk identifiers. Graph fields
can contain sensitive signatures and documentation. Compiler edges and optional per-file SCIP document hashes transfer with the graph.
Source bodies, private edits, unresolved references, raw compiler artifacts,
SCIP definition and external-reference tables and search indexes stay out
of the transfer.

Revocation blocks later network requests. It cannot recall downloaded data.
Manifests, partial chunks, previous versions, orphaned stages and private
overlays persist locally without automatic expiry or encryption. Restrict
filesystem access. When required, close readers and remove the dedicated
cache under the site's retention policy. Use a fresh root on identity or
server changes. Hashes detect corruption. The client
knows the server by its TLS certificate, and does not check who answers on
loopback.

## Measurements and limits

See ../../baseline/sync.json. Each generation has three files. One file
changes a helper and its call, retaining 75 additional functions. The other
large file stays unchanged. The delta replaces the entire affected file.
Wire counts include JSON, Base64, tokens, requests, responses and newlines,
excluding TCP and TLS overhead.

| Transfer | Patch bytes | Application bytes |
|---|---:|---:|
| Cold generation 1 | 93,243 | 126,121 |
| Full generation 2 | 93,243 | 126,121 |
| One-file delta to generation 2 | 45,907 | 63,198 |
| Retry after one saved chunk | 45,907 total | 19,083 additional |
| Unchanged generation | 0 | 482 |

This measures volume only. An earlier JSON integer-array encoding used
328,198 application bytes for the same 93,243-byte generation 2 graph.
The client sends up to 250 frames on one connection. Chunks are 32 KiB and the serialized
snapshot and patch each have a 64 MiB limit. These limits do not cap peak
memory. The server serializes exports behind a mutex, reads the whole visible
graph and retains one graph and transfer. Eviction or restart can require a
full retry. The client rebuilds a complete SQLite file even for a delta and
rehashes it on offline open. Large graphs, sustained concurrency, interruption
during activation and storage reclamation need further testing.
