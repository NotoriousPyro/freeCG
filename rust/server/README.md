# Team server reference

To run a server, follow the [team server guide](../../docs/team-server.md). It covers deployment, tokens and grants, publishing, sizing, monitoring, upgrades, backup and rollback. This page has the protocol, the settings and the tests.

## Query service

The store is a directory of SQLite files (FREECG_STORE) or PostgreSQL
(FREECG_DATABASE). Exactly one must be set. `src/files.rs` has the first and
its rules, and `src/store.rs` the interface of both. Whoever can read the
directory can read all of its repositories.

The database roles have cross-repository scope, so the server enforces the
grants. Keep both database credentials on the host and give the query process
only FREECG_DATABASE. Apply writer.sql only for the trusted publisher.
A database on another machine is only used with TLS and a checked certificate
(`rust/postgres/src/connect.rs`).

`--listen PORT` binds 127.0.0.1. `--listen IP:PORT` with an address other than
loopback needs FREECG_TLS_CERT and FREECG_TLS_KEY, or the server does not
start. With both set, every connection has to use TLS 1.2 or 1.3. The files are
compared for each connection, and a new pair is used from then on. `rust/tls`
has the shared code, with rustls and the ring provider.
`tests/team.rs` checks certificates, silent clients, renewal and two servers on
one store. All of it runs on loopback.

Send one JSON object per line over the connection. Replace the example
token with the assigned bearer credential. Clients need no checkout.

```json
{"token":"<token>","request":{"op":"list"}}
{"token":"<token>","request":{"op":"search","repository":"project","generation":2,"query":"target","limit":3}}
{"token":"<token>","request":{"op":"nodes","repository":"project","generation":2,"ids":["file:target.ts"]}}
{"token":"<token>","request":{"op":"edges","repository":"project","generation":2,"ids":["file:target.ts"],"incoming":false}}
{"token":"<token>","request":{"op":"source","repository":"project","generation":2,"path":"target.ts"}}
```

The service serves 32 TCP connections at a time (FREECG_CONNECTIONS, 1 to 256),
with 256 frames per connection and 16 KiB per frame. Each frame has ten seconds
to arrive, the first one together with the TLS handshake, and each answer 30
seconds to be taken. A connection takes one of the 32 turns only after its
first frame has arrived, so silent clients do not hold up others. Up to 32 more
connections may be arriving or waiting, for at most three seconds after their
first frame. The rest are closed at once.

The line `health` as the first frame is answered with `{"ok":true}`, without a
token. `freecg-server health PORT` sends it. A server with TLS answers it with a
TLS alert, which counts as well.

Queries accept up to 50 search hits or 64 node IDs. Edge batches above
256 rows fail rather than silently truncating. The response check is
256 KiB after serialization. The five-second application deadline is
cooperative. PostgreSQL statement timeout is two seconds. A rejected
frame ends the connection. The service rechecks tokens and grants before
returning data. A statement that already runs may not be interrupted.

FREECG_TRAVERSAL chooses how edges are read: `direct` from the store, which
is the default, `csr` from a snapshot in memory once it is built, or
`csr-wait`, which builds it first. The last two are experimental. A process
keeps the snapshots of its four most recent generations. The request
`{"op":"traversal","repository":"project","generation":2}` tells which one
served a generation. `node rust/postgres/traversal.cjs CHECKOUT OUT.json`
compares the three.

Answers to `search`, `nodes` and `edges` are kept in memory for the next equal
request, up to FREECG_ANSWERS_MB megabytes (64, 0 for none). They cannot be out
of date: the rows of a publication never change, which the database enforces,
and every request still checks token, grant and that its generation is the
visible one. The time of publication is part of the key, because a restored
database can use a number again. Source files are not kept.

For a trusted local launcher, omit --listen and supply FREECG_PRINCIPAL
and FREECG_GRANTS. The default stdio mode accepts one inner request.
--session accepts up to 256. Never let untrusted clients set the process
environment. The TCP transport ignores FREECG_PRINCIPAL.

## Git publisher

Run freecg-ingest separately on the host, as the [guide](../../docs/team-server.md#publish) shows. FREECG_SOURCES
points to a private authorization file. Each repository entry fixes the
canonical absolute checkout (expand Windows short names first), private cache,
separate scratch directory, job token digest, exact approved HEAD commit and
expected and next revisions. Pass the job on stdin through a trusted launcher.
The publisher reads Git objects and accepts no job-supplied paths, URLs or
database settings.

It indexes the languages that the freecg command indexes and applies the
freecg.json of the commit. A file with syntax errors keeps what could be
recovered, unless the job has a SCIP artifact, which needs every file intact.
It reads no [library jars](../extraction/README.md#library-jars) for Java, Kotlin and
Scala, because the graph must follow from the commit alone.
Keep its repository namespace separate from completed v10 imports.

The version of the extractor is part of cache keys and publication
fingerprints. The first generation after an upgrade therefore compares every
file again, and stores the rows that changed. Keep full v10 imports separate. Add --js to the --ingest --sync integration run to test
mixed committed sources, fresh TypeScript parity and a private JSX overlay.
Add --polyglot for Python direct imports and Go package calls, --jrust for Rust and Java, --cfamily for C, C++ and C#, --eight for the eight same-name helpers, --markup for templates and file-only formats, --components for Svelte, Vue, Astro and XML and --loaders for a typed dynamic import.

Source bodies default to off. To enable them, supply the absolute private
directory in the publisher's optional bodies field and set FREECG_BODIES
on the reader to the same directory. Grant source access explicitly per
principal and repository. The publisher only stores indexed committed blobs
up to 128 KiB. The reader checks the file hash against the pinned generation.
Bodies and scratch backups can outlive publication failure or rollback.
Operators must manage retention independently.

If a job loses its acknowledgement, retry the identical authorized job.
A damaged body is rejected. Restore it from the trusted backup before
retrying. Keep the prior content directory until rollback testing is complete.

## Integration test

Prepare the disposable Windows PostgreSQL dependencies
in ../postgres/README.md first. The expected graphs of the TypeScript reference
are in baseline/saved. Run from the repository root.

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-server --features ingest --bins
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-postgres --example check
node rust/postgres/test.cjs --restart --rust --server --ingest --network-report
```

This creates an isolated cluster, logins, fresh test credentials, Git fixture
and loopback listener, and shuts them down after the test. --network-report
writes baseline/network.json. Add --measure to rerun the separate one-request
and stdio session benchmark.

## Concurrent loopback test

Four persistent connections across two principals issued 40 searches and
40 listings after warmup. The recorded run had 80 correct responses over
about 61 ms. Median latency was 2.39 ms and p95 was 3.46 ms. Rejection
tests and token revocation on an existing connection ran outside the timed
interval. This short local run does not establish sustained server capacity.
See baseline/network.json and rust/server/tests/network/load.cjs.

## Local measurements

The optional --measure flag requires the baseline Python dependencies.
See baseline/team.json for raw timings and machine details in
baseline/evidence/report.json. On Windows with PostgreSQL 17.12 over
loopback, each mode ran one warmup and 20 sequential target searches
for three IDs, all verified. The OS page cache was not flushed.

| Mode | Median ms | p95 ms | Observed private bytes, median |
|---|---:|---:|---:|
| Fresh process | 49.719 | 149.131 | 3,649,536 |
| Existing session | 2.697 | 3.357 | 3,997,696 |

Fresh invocations include process and database startup, shutdown and
polling. Sessions time a request through response on open pipes. Fresh
memory is a sampled process peak. Session memory is sampled after each
reply. Neither includes PostgreSQL. These are different client scenarios,
not a graph traversal comparison. This comparison used a single client. The session test revoked its grant after the last measured
request and verified that the same process rejected the next request.

## Optional compiler evidence

The trusted per-repository approval entry in FREECG_SOURCES accepts an
optional scip object with path (an absolute local file) and sha256 (the
lowercase digest of that exact file). An ordered nonempty array of these
objects is also accepted. Each file needs its own approval. Directories
are excluded. Later documents replace earlier ones for the same path.
The integration replay rejects an empty array and a substituted third
file before accepting the approved three inputs. Supply the matching Git
commit. The publisher reads the approved bytes once, verifies their hash
and binds them to the committed graph. A job cannot provide its own path
or override the digest. A new artifact requires a new generation. Omit the
object for ordinary native indexing. No compiler is launched.

For the combined integration replay, prepare the binaries as in the sync
README and make Python available for the deterministic fixture generator.

```powershell
node rust/postgres/test.cjs --restart --rust --server --ingest --sync --js --scip
```

This verifies artifact substitution rejection, an unauthorized request
field, a document change with unchanged source bytes, external occurrence
aggregation and clean TypeScript parity on PostgreSQL. Reapply reader.sql
for the scoped files.scip_doc_hash grant on an existing installation.
