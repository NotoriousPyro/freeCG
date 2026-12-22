# Local team deployment

Build the reference and prepare the disposable Windows PostgreSQL dependencies
in ../postgres/README.md first. Run from the repository root.

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-server --features ingest --bins
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-postgres --example check
node rust/postgres/test.cjs --restart --rust --server --ingest --network-report
```

This example creates an isolated cluster, logins, fresh test credentials,
Git fixture and loopback listener. It shuts them down after the test.
--network-report writes baseline/network.json. Add --measure to rerun the
separate one-request and stdio session benchmark.

## Query service

Apply PostgreSQL migrations 001, 002 and 003 in order in a dedicated database.
Create a freecg_reader login with a connection limit of eight and apply
reader.sql as the database owner. Create the separate freecg_writer login
and apply writer.sql only for the trusted publisher. The database roles
have cross-repository scope. Keep both credentials on the server and give
the query process only FREECG_DATABASE, the reader connection string.
Database connections use NoTls and assume a local PostgreSQL endpoint.

For TCP, configure two private JSON files. FREECG_TOKENS points to a map
from the lowercase SHA-256 digest of each token's ASCII text to its principal
name. Use independent random 32-byte values encoded as 64 lowercase hex
characters. FREECG_GRANTS points to a map of principal names to repository
permissions. For example, a graph-only reader and an explicit source reader
can be configured together.

```json
{"reader":["project"],"author":[{"repository":"project","source":true}]}
```

Launch rust/target/release/freecg-server.exe --listen 0. The first stdout
line contains the chosen port. A fixed local port is also accepted. The
listener binds only 127.0.0.1. It has no TLS. Keep tokens out of logs and
use an authenticated encrypted tunnel for remote access. The loopback
test does not verify a tunnel or a public deployment.

Send one JSON object per line over the connection. Replace the example
token with the assigned bearer credential. Clients need no checkout.

```json
{"token":"<token>","request":{"op":"list"}}
{"token":"<token>","request":{"op":"search","repository":"project","generation":2,"query":"target","limit":3}}
{"token":"<token>","request":{"op":"nodes","repository":"project","generation":2,"ids":["file:target.ts"]}}
{"token":"<token>","request":{"op":"edges","repository":"project","generation":2,"ids":["file:target.ts"],"incoming":false}}
{"token":"<token>","request":{"op":"source","repository":"project","generation":2,"path":"target.ts"}}
```

The service accepts eight concurrent TCP connections, 256 frames per
connection and 16 KiB per frame. Each frame has ten seconds to arrive.
Queries accept up to 50 search hits or 64 node IDs. Edge batches above
256 rows fail rather than silently truncating. The response check is
256 KiB after serialization. The five-second application deadline is
cooperative. PostgreSQL statement timeout is two seconds. A rejected
frame ends the connection. Replace the token or grant file atomically
to revoke future access. The service rechecks both before returning data.
No guarantee of interrupting a statement already running is made.

FREECG_TRAVERSAL chooses how edges are read: `direct` from PostgreSQL, which
is the default, `csr` from a snapshot in memory once it is built, or
`csr-wait`, which builds it first. The last two are experimental. A process
keeps the snapshots of its four most recent generations. The request
`{"op":"traversal","repository":"project","generation":2}` tells which one
served a generation. `node rust/postgres/traversal.cjs CHECKOUT OUT.json`
compares the three.

For a trusted local launcher, omit --listen and supply FREECG_PRINCIPAL
and FREECG_GRANTS. The default stdio mode accepts one inner request.
--session accepts up to 256. Never let untrusted clients set the process
environment. The TCP transport ignores FREECG_PRINCIPAL.

## Git publisher

Run freecg-ingest separately on the host. Set FREECG_WRITER_DATABASE to
the publisher connection string and FREECG_SOURCES to a private authorization
file. Each repository entry fixes the canonical absolute checkout (expand Windows short names first), private cache,
separate scratch directory, job token digest, exact approved HEAD commit and
expected and next revisions. Provision all directories beforehand. Use a
separate publisher token. The following values are illustrative.

```json
{"project":{"checkout":"F:/Team/repo","cache":"F:/Team/cache","scratch":"F:/Team/scratch","publisher_sha256":"<digest>","commit":"<full-commit>","expected":0,"generation":1}}
```

Pass the job on stdin through a trusted launcher.

```json
{"token":"<publisher-token>","repository":"project","commit":"<full-commit>","expected":0,"generation":1}
```

The checkout must already contain the approved commit. The publisher reads
Git objects and accepts no job-supplied paths, URLs or database settings.
It indexes the languages that the freecg command indexes and applies the
freecg.json of the commit. A file with syntax errors keeps what could be
recovered, unless the job has a SCIP artifact, which needs every file intact.
Keep its repository namespace separate from completed v10 imports. The
server-side approval file must be updated for each new commit and revision.
There is no automatic fetch or CI hook. A rejected job exits with an error
and writes its reason to standard error.

The version of the extractor is part of cache keys and publication
fingerprints. The first generation after an upgrade therefore sends every
file again. Keep full v10 imports separate. Add --js to the --ingest --sync integration run to test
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
Inspect freecg_visible and restore the previous published generation using
the procedure in ../postgres/README.md if needed. Keep the prior content
directory and backups until rollback testing is complete. A damaged body
is rejected. Restore it from the trusted backup before retrying. Never
reuse an abandoned generation number.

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
