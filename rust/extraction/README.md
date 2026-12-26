# Local extraction migration

Run these commands from the repository root with the dependencies described in
[baseline/README.md](../../baseline/README.md). The answers of the TypeScript
reference are [saved](../../baseline/saved/README.md).

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-extraction -p freecg-overlay --all-features --examples
node baseline/decode.cjs --fallback
python -B baseline/recovery.py
python -B baseline/recovery.py --js
```

The first comparison matched 206 native samples, including all 41 inventory entries.
The other 15 samples matched through the TypeScript fallback, now with saved answers. These
include malformed sources, two Pascal project constructs and an Objective-C
header with nullability macros. The inventory measures sample coverage only.

The second comparison tests real Git checkouts in separate processes against
fresh TypeScript indexes. See baseline/recovery.json for
node and edge multiset differences, including locations, attributes, metadata,
provenance and repeated edges. Exclude timestamps and edge row IDs. Incoming
and outgoing rows must agree and a restarted process must reuse its cache.
The nineteen TypeScript states cover competing files, inline and clause-level
type imports, changed bindings, repeated imports, deletions, malformed
inputs, receiver edits, re-export redirection, factory edits and repair. The Rust path
matched a fresh graph in seventeen states. The other two states cover
the default import and callback corrections under v8 and v10. The pinned TypeScript sync
path retained two stale targets in each of the named and star re-export cases, detailed below. Unresolved reference rows are
checked separately by baseline/decode.cjs on the earlier language fixture.

## Selecting the client extractor

Native is the default and needs no Node executable. The other modes need the
TypeScript reference, which left this repository after commit
[81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c). For a trusted local
migration checkout, the sync client's offline command with a checkout
argument accepts these launch settings when built with the native feature.

```powershell
$env:FREECG_REFERENCE_NODE = (Get-Command node.exe).Source
$env:FREECG_REFERENCE_SCRIPT = "C:\PATH\TO\OLD\CHECKOUT\scripts\freecg-reference.cjs"
$env:FREECG_EXTRACTOR = "fallback"
```

- `native` rejects unsupported files in the selected slice.
- `fallback` uses the local reference only for an explicit kernel deferral.
- `reference` forces TypeScript extraction on local cache misses. The Rust
  resolver still runs. Use the original CLI for a full pipeline rollback.

Only use trusted absolute paths. The adapter passes file content via stdin,
clears inherited credentials and Node preload settings, and limits each
reference process to 15 seconds and 32 MiB output. A failed recovery stops
the overlay update. The previous committed graph can still be opened offline.
The publisher always uses native extraction. Reference-built backups have
a separate scope. The mode, paths, expected reference revision and native
configuration participate in cache identity. Rebuild with a fresh cache if
replacing the reference binaries in place. The adapter trusts the selected
build and does not verify its provenance.

Each deferred cache miss starts a
Node process. No performance benefit is claimed. The native checkout inventory uses the same
classification for committed and private files. It includes TypeScript
(.ts, .mts, .cts), TSX, JavaScript (.js, .mjs, .cjs, .xsjs, .xsjslib),
JSX, Luau, Python (.py, .pyw), Go (.go), Rust (.rs) and Java (.java). Wider resolution, SCIP handling and other file types remain
pending.

## Further local comparisons

After building, run `python -B baseline/polyglot.py` with each switch.

| Switch | Scope and limitations |
| --- | --- |
| `--cfamily` | C, C++, C# and a .h file switching grammar. Macro expansion, pointer shadowing and overloads remain partial. |
| `--eight` | Kotlin, Swift, Dart, Ruby, PHP, R, Lua and Scala. Each file calls a helper with the same name. These fixtures cover lexical calls, not complete module or receiver inference. |
| `--loaders` | A typed lazy import, default alias, static open and instance call. Rename and rollback check the provider and caller together. |
| `--components` | Vue, Svelte, Astro, MyBatis and plain XML. The Svelte and Astro templates call local functions after an emoji. The Vue reference extracts the function but emits no call site for this interpolation. |
| `--markup` | Razor markup, Liquid, YAML, Twig and properties. Embedded C# blocks defer. The last three formats track files only. |

The v16 component pass translates embedded script locations to the source
file while keeping the original block-relative symbol IDs. The two recorded
template calls have column 6 in UTF-16 units. See baseline/components.json
for the five-file edit, restart and rollback comparison. Multiple script
blocks can produce duplicate IDs. Module resolution
remains incomplete.

The markup fixture exposes a cross-language false call. The JSX heuristic
in SpannerCG's src/resolution/callback-synthesizer.ts selects a same-name component
without checking the language. The Razor tag cannot invoke a Shopify
snippet in this fixture. Fresh TypeScript adds that edge, incremental
TypeScript drops it on edit and rollback, and Rust consistently omits it.
The probe verifies the full discrepant row. Server ingestion uses distinct
tag and snippet names to check strict equality.

### Frameworks

Detection uses the source files, not manifests. A framework named only in a
manifest activates nothing, and a handler that cannot be proven stays unresolved.

| Command | Coverage |
|---|---|
| `python baseline/web_frameworks.py` | JavaScript frameworks, including React, React Native, Vue, Svelte, Express and NestJS. |
| `python baseline/server_frameworks.py` | Spring, Django, Flask, FastAPI, Rails, Laravel, Drupal, ASP.NET, Go routers, GoFrame, Play, Rust web frameworks, Vapor, SwiftUI/UIKit, CICS and Swift/Objective-C bridging. |

Both edit and roll back each fixture. The server script fails on any framework
difference without a reason in `baseline/server-frameworks/explained.json`, and
on any reason that no longer applies.

### Run-time dispatch

freeCG also links calls that only happen at run time: event emitters, callbacks,
interface and virtual dispatch, JSX and Vue components, state stores, job queues
and C function pointers. These edges carry `provenance: heuristic` and name the
synthesizer, most with the place of registration. A name match alone is generally
not enough, and an ambiguous call stays unresolved.

`python baseline/synthesizers.py` compares 19 projects with
the saved answers of the reference through an edit and a rollback. SCIP-verified overrides and `.def`
includes for C tables are not ported.

## TypeScript and JavaScript

Calls resolve from declared types, inferred results, imports and CommonJS
exports. A receiver of unknown type stays unresolved. `baseline/ts-audit/audit.cjs`
checks every site against the TypeScript compiler. See its header comment and
[the results](../../baseline/ts-audit/summary.json).

From v57 on, `(c) => c.text()` has a link if the context states what `c` is: the
parameter of the called function, a typed variable, object, array, result, class
property or component attribute. [A second reader](src/resolve/script/reader.rs)
writes the types and values of a file as rows, and
[the checker](src/resolve/script/check.rs) follows them through generics,
overloads, type guards, checks of a discriminant, `Promise` and lists.

- If the signatures that can accept a function disagree about the class of a
  parameter, it has no type. If they agree about the class but not about its type
  arguments, only members that do not depend on them are followed.
- The types of the language itself come from [a short list](src/resolve/script/lib.d.ts).
  Conditional and template literal types are unknown.
- A call of an overloaded member links to the signature that accepts it, if the
  arguments decide.
- `export { a }`, `export { default as a } from` and `export * as a from` have links
  and lead further. A package whose entry is a built `.mjs` leads to its source.
- The rows are dropped after every 1,024 files, since they would add more than 1 GB
  to VS Code.

## Rust and Java

Run `python -B baseline/polyglot.py --jrust` after building the examples.
The v12 scope includes Rust free functions and explicit crate imports,
Java methods and static calls. Each language has its own candidate index.
Cross-language name collisions affect exact-match confidence. The fixture
intentionally reuses helper and twice in both languages and renames twice
to triple before reverting. The test checks target paths, metadata and
both edge directions after process restart. Java, Kotlin and Scala
references resolve from scopes, imports, packages and inferred types.
JDK and standard library signatures supply types but are never a target.
Anything ambiguous stays unresolved. `baseline/jvm-audit` checks them
against javac, kotlinc and scalac.

### Library jars

In `client.newCall(request).execute().use { parse(it) }` the type of `it` can come from a
library. If a build has already downloaded its jar, freeCG reads the signatures in the class
files ([`jars`](src/jars/mod.rs)). They only tell types: a library gets no nodes and no links.

- **Which jars.** Those that the build files name with an exact version: `pom.xml`, Gradle
  files, version catalogs, `gradle.properties`, `gradle.lockfile`,
  `verification-metadata.xml`, sbt and Mill. The caches of Maven, Gradle, Ivy and Coursier
  are searched. freeCG downloads nothing and runs no build. A jar that only another library
  needs is used only if a lock file names it.
- **Who wins.** Code of the project and the built-in signatures of the JDK, Kotlin and Scala
  come before a jar. A jar with a class of the project is an older build of it and is not
  used. Of several versions of a library the newest counts.
- **Jars are not trusted.** All lengths are checked, and sizes, entries and nesting are
  limited. A jar that breaks a rule is left out.
- **Two machines can have different links.** They depend on the jars that each has. A few
  more or less links into the project are the only difference. `freecg_status` shows how
  many jars are used. The graph of a commit and the team server use none, so they are the
  same everywhere.

Rust edges follow imports, workspace crates, declared types, fields and
generics. Standard library names and ambiguous matches stay unresolved, as do
generic trait calls and macro-generated items. Crate names are derived from
directories, not from Cargo.toml. `baseline/rust-audit/audit.py` checks the
edges against rust-analyzer. See its docstring and
[the results](../../baseline/rust-audit/summary.json).

## Python and Go

References are resolved from scopes, imports and types, not by name. A name
with several possible targets stays unresolved.

| Judge | Projects | Precision | Recall | Reference precision | Reference recall |
| --- | --- | --- | --- | --- | --- |
| go/types ([summary](../../baseline/go-audit/summary.json)) | 12 | 100% | 99.7% | 87.5% | 82.3% |
| pyright ([summary](../../baseline/python-audit/summary.json)) | 12 | 99.998% | 99.5% | 77.2% | 71.4% |

Some of these projects led to fixes, so only the last blind set is untouched
evidence: mux and viper for Go, werkzeug for Python. It had no wrong edge and
at least 99% recall. In an earlier blind set, fzf and zerolog first ran at
97.0% and 90.9% precision.

Known gaps: platform variants, unions whose classes declare different methods,
and types known only to third-party code. Go module paths are inferred from
imports, so a nested module whose directory differs from its path can be missed.

## C, C++, Objective-C, PHP and Ruby

Calls and types resolve from declarations, includes, namespaces and inferred
receiver types. Unknown receivers, equal candidates and library names stay
unresolved. The figures add up all projects of a language.

| Language | Judge | Projects | Precision | Recall | Reference precision | Reference recall |
| --- | --- | --- | --- | --- | --- | --- |
| C | clang ([summary](../../baseline/clang-audit/summary.json)) | 4 | 99.98% | 97.8% | 93.8% | 74.9% |
| C++ | clang | 6 | 99.94% | 97.9% | 77.4% | 57.1% |
| Objective-C | clang with stub Apple headers | 2 | 100% | 96.1% | 77.5% | 71.5% |
| PHP | PHPStan ([summary](../../baseline/php-audit/summary.json)) | 5 | 100% | 99.8% | 93.6% | 84.1% |
| Ruby | run-time trace ([summary](../../baseline/ruby-audit/summary.json)) | 5 | 99.98% | 87.8% | 83.9% | 58.8% |

The summaries also hold the first run on 12 projects that were unseen until
then. Known gaps: untyped Ruby parameters and classes built at run time, code in
inactive `#if` branches, and Objective-C types from headers detected as C. The
Ruby trace judges only code that the test suites ran, and no imports.

v55 learns Ruby types from the code around: a parameter has the types that
resolved calls pass, a container those of the values put into it, and a block
runs in the object that evaluates it. More than eight alternatives are unknown.

## JavaScript and JSX

The --js replay adds ten states in baseline/js-recovery.json. It compares
decoded nodes and both edge directions with a fresh TypeScript graph and
checks incremental TypeScript results against the same reference. It includes
an actual JSX expression, competing modules, aliases, syntax recovery,
cross-language calls and process restarts.

| Available candidates for ./lib | JS caller | JSX caller | TypeScript caller |
|---|---|---|---|
| lib.js, lib.jsx, lib/index.js | lib.js | lib.jsx | lib.js |
| Remove lib.js | lib.jsx | lib.jsx | lib.jsx |
| Remove lib.jsx too | lib/index.js | lib/index.js | lib/index.js |
| Add lib.cjs | lib.cjs | lib/index.js | lib/index.js |
| Also add lib.mjs | lib.mjs | lib/index.js | lib/index.js |

One destructured require fixture produced no explicit import binding in
the decoder. The reference resolved a bare call to a unique top-level
function by exact name with confidence 0.9 for JavaScript and 0.5 for
TypeScript calling JavaScript. The resolver now uses a per-snapshot name
index for this case. A globally ambiguous name with no local declaration
remains unresolved. This does not model the complete CommonJS module system.
Package exports, path aliases, computed requires and ambiguous-candidate
ranking need separate evidence. The replay covers graph behavior, not a
performance comparison.

## Optional SCIP input

The Rust path accepts ordered local SCIP protobuf indexes for a committed
Git snapshot. The caller supplies the artifact for the exact commit. No build
tool runs. A matching checksum proves the approved bytes were read. It cannot
establish that the compiler processed the intended source revision.

Run from the repository root with Git available.

```powershell
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-overlay --features native --example scip
python -B baseline/scip.py
```

The example accepts CACHE CHECKOUT BACKUP and zero or more artifact paths. Use
absolute paths and a fresh backup outside the cache and Git checkout. The
library entry point is freecg_overlay::checkout::bootstrap_scip. The artifact
digest participates in the baseline identity. The extraction cache key omits
that digest because compiler binding happens after source decoding.

The fixture compares normalized nodes, edges, files, unresolved references,
SCIP definitions and external references against a fresh TypeScript index.
The TypeScript incremental path was compared once for all three artifact
versions. See ../../baseline/scip.json for table counts, graph hashes and call
sites. The fixture has two covered files and one uncovered caller.

| State | Source parses | Compiler links | Bound definitions | External rows |
|---|---:|---:|---:|---:|
| No artifact | 3 | 0 | 0 | 0 |
| Add compiler evidence | 0 | 1 | 2 | 0 |
| Edit two files and regenerate | 2 | 2 | 3 | 0 |
| Regenerate artifact only | 0 | 2 | 3 | 1 |
| Disable compiler evidence | 0 | 0 | 0 | 0 |

All process restarts reused the published graph. Two external occurrences
aggregated into one row. Empty and truncated inputs failed before publication.
Unrelated dirty edits preserved both compiler links in both directions.
Changing their target invalidated both, and restoring it recovered both.
An edited endpoint invalidates the source file's whole compiler partition
in a private overlay. The ordinary resolver handles that file until its
committed content returns. Unchanged uncovered files still use ordinary
resolution, and covered imports and exports remain eligible for resolution.

The input cap is 64 MiB. The decoder budgets 256 MiB for requested vector
capacity, copied strings and hashes. Neither limit bounds total process memory.
The current implementation decodes the artifact and rebuilds the SQLite
snapshot on a new digest. Zero source parses does not imply zero rebuild
cost. The binder has unit coverage for constructors, interfaces, nested
containers, duplicate sites, self-links, unique suffix
matching and ambiguous paths. The differential test covers a small synthetic
TypeScript corpus. Large real artifacts, derived
bridges and complete cross-language semantics remain unverified.

### Ordered compiler inputs

Run `python -B baseline/scip_multi.py` with psutil available after the same
build. Local arguments may be files or directories. Directories expand
depth first in native path order, including lowercase .scip files only.
Use explicit files when ordering matters. The reference uses localeCompare,
which can order mixed case, punctuation and non-ASCII names differently.
The last document for a path wins. An ordered list of content hashes
identifies a multi-file graph. A single file retains its original identity.

The corpus accepts at most 4096 artifacts and 64 MiB combined. Directory
depth is capped at 64 with up to 4096 candidate entries per directory.
Each protobuf must independently contain documents. All inputs share
the decoder allocation budget. Empty directories, a truncated middle input
and a record split across files failed without replacing the prior graph.
Changing only the second file and reversing duplicate documents matched
TypeScript sync with zero source parses. Restart also parsed zero files.

The four alternating pairs in [the raw report](../../baseline/scip-multi.json)
each use fresh Git repositories and caches on Windows. Setup is excluded.
Two synthetic artifacts total 17,400 bytes across 200 TypeScript files.
All six normalized tables matched in each pair including 500 nodes, 600
edges and 200 definitions. The native reader saw 100 compiler links in
each traversal direction.

| Whole process median | Wall ms | Sampled peak RSS MiB | Sampled peak private MiB |
|---|---:|---:|---:|
| TypeScript index with WASM | 1241.75 | 368.6 | 671.1 |
| Rust release example | 700.85 | 27.1 | 41.6 |

Timing includes startup. The Rust example also opens and syncs a checkout
and reads both edge directions. OS caches were uncontrolled. The sampler
waits 10 ms between process-tree scans. Short peaks may be missed and
shared resident pages counted more than once. Windows private bytes include
nonresident allocations. These measurements cover only these commands and
small generated documents. They cannot isolate decoder cost or predict
large compiler workloads.


## Pinned repository differential

After the example build above, run these commands at the repository root.

```powershell
node baseline/source-parity.cjs
python -B baseline/source_graph.py
```

Both use the 218 .ts files under src at b4f30132ff1c80596efc96154861bfd3c344b17d.
The first compares ordered extraction outputs after dropping timings and
node update timestamps. All 218 files matched natively under v23. The comparison
fails on any deferral. In SpannerCG's src/db/spanner-push.ts at line 525, tree-sitter
treats the array suffix of a TypeScript import type cast as an empty
element access. TypeScript reports no syntax diagnostics. The kernel
accepts only this missing-index shape and checks every node kind, field,
missing flag and UTF-16 span against a second parse. Other error shapes
still defer. The extra work is bounded to inputs up to 4 MiB.
Native resolution now recovers the compiler-confirmed store.close call
in this file. Full graph parity remains open.
See [source-parity.json](../../baseline/source-parity.json).

The second builds a temporary Git repository from just those sources.
It compares normalized node and edge multisets with a fresh TypeScript
index, checks both traversal directions and reopens the local cache.
**This command exits 1 while any graph differences remain.** It writes
[source-graph.json](../../baseline/source-graph.json) before exiting.
It does not compare persisted unresolved rows or exercise server fallback.

| Local resolver | Missing nodes | Extra nodes | Missing edges | Extra edges |
|---|---:|---:|---:|---:|
| v3 | 0 | 0 | 8596 | 280 |
| v4 | 0 | 0 | 8372 | 280 |
| v5 | 0 | 0 | 2133 | 0 |
| v6 experiment including weak method guesses | 0 | 0 | 967 | 0 |
| v6 retained | 0 | 0 | 1479 | 0 |
| v7 | 0 | 0 | 1434 | 0 |
| v8 | 0 | 0 | 1343 | 0 |
| v9 | 0 | 0 | 1333 | 0 |
| v10 | 0 | 0 | 1409 | 0 |
| v17 | 0 | 0 | 1401 | 0 |
| v18 | 0 | 0 | 1400 | 0 |
| v19 | 0 | 0 | 1397 | 0 |
| v20 | 0 | 0 | 1394 | 0 |
| v21 | 0 | 0 | 1594 | 0 |
| v26 | 0 | 0 | 1593 | 0 |
| v34 | 0 | 0 | 1592 | 0 |
| v35 | 0 | 0 | 1598 | 0 |
| v37 | 0 | 0 | 1586 | 0 |

### Declared types and agreeing assignments

- v37 recovers the 12 instance methods that the compiler confirmed and v35 missed. All 427 retained targets match the compiler, and no edge was added elsewhere.
- Evidence now comes from every assignment to a variable, typed fields and constructor parameters, elements of a typed `Set`, inline function types and `InstanceType<typeof import(..)>`. Every assignment must lead to the same class. An unknown one rules out the inference.
- The [paired measurement](../../baseline/syntax-v36-resolve.json) shows no speedup: a median difference of +3.5 ms and about 0.6 MB more memory.

### Typed map results

- v35 recognises [same-constructor collection resets](../../baseline/collection-audit/README.md). This eliminates six false links shared with the reference.
- v34 follows immutable module-level bindings to `new Map<K, T>()` with a single named value type. A later `const item = map.get(key)` can supply that type to an instance call. The existing resolver requires a unique class and method in the current graph.
- The compiler confirmed `w.ingestEventForTests` at SpannerCG's src/sync/watcher.ts line 995. Tests cover shadowed collections, custom Map constructors, union value types, deleted methods and static replacements.
- A module binding or import named Map disables this inference. The syntax pass cannot prove that the standard library has no ambient overrides.

The [first implementation](../../baseline/syntax-v34.json) expanded the collection scan to 26 additional files. Its median was 583.4 ms against 575.2 ms for 139acaa. It lost eight of 12 pairs. The final implementation uses existing module bindings and checks import clauses.

The [second measurement](../../baseline/syntax-v34-scoped.json) split 12 pairs evenly. The median was 570.5 ms against 569.4 ms. Median private bytes decreased by 128 KiB and median peak working set decreased by 178 KiB. Both trials produced identical raw graph and hint digests for the two implementations. These measurements do not establish a speedup or a stable memory reduction.

For the second measurement, save the release syntax_cost.exe from 139acaa as `rust/target/syntax_139acaa.exe` before building the current release examples. Run from the repository root on Windows.

```powershell
python -B baseline/syntax_cost.py --previous rust/target/syntax_139acaa.exe --compare-hint-changes --pairs 12 --output baseline/syntax-v34-scoped.json
```

### Objective-C and ArkTS

- v33 adds [Objective-C](vendor/objc/README.md) and [ArkTS](vendor/arkts/README.md). The ArkTS walker uses the TypeScript kernel with its own grammar and ArkUI syntax. The original Node binding keeps its language list.
- Run `python -B baseline/polyglot.py --objc` to [switch a two-label selector](../../baseline/objc.json). Both imports point to the header. All 10 nodes and 10 edges matched on index, edit and rollback. The fixture does not exercise Swift bridging.
- Run `python -B baseline/polyglot.py --arkts` to [switch child components](../../baseline/arkts.json). All 11 nodes and 11 edges matched fresh graphs. TypeScript sync dropped the state callback on edit and rollback. Rust checks the syntax tree for writes to decorated fields.
- Run `python -B baseline/polyglot.py --ark-collision` for the [mixed Svelte and ArkTS case](../../baseline/ark-collision.json). The TypeScript framework matcher redirected `Badge()` to Badge.svelte. Rust resolved Badge.ets. The PostgreSQL replay names the Svelte file StatusBadge.svelte to require exact comparisons across ingestion and offline sync.

### COBOL

- v31 adds the [patched COBOL parser and scanner](vendor/cobol/README.md). Free-format files use the reference column shift. Copybook lookup ignores case, prefers .cpy files and then prefers the same directory.
- Run `python -B baseline/polyglot.py --cobol` to [replay fixed and free format](../../baseline/cobol.json). The program call changed from DEBIT to CREDIT. The copybook and paragraph stayed linked. All 12 nodes and 11 edges matched through rollback and restart parsed zero files.
- The fixtures do not establish CICS transaction resolution. Malformed sources and byte order marks defer to TypeScript.

### VB.NET

- v30 adds the [patched VB.NET grammar](vendor/vbnet/README.md). The parser receives a final newline when the source lacks one, matching TypeScript preprocessing.
- Run `python -B baseline/polyglot.py --vbnet` to [replay the receiver change](../../baseline/vbnet.json). Initial index and rollback matched 16 nodes and 17 edges. On edit both TypeScript paths kept the method from the variable name. Rust used the method declared on the new type. Every other row matched.
- v53 resolves VB.NET by scopes and types, with names in any letter case, root namespaces and imports of the `.vbproj`, modules, extension methods and overloads. All members of a structure are declared, where the reference has only the first. The [comparison with the compiler](../../baseline/accuracy/README.md) has the results.
- v70 makes a `Const`, a `Shared ReadOnly` field and a `ReadOnly` field of a module a `constant`, and links it to the declarations of the same file that use it. The links have the form of those in C#: `references` with `valueRef` and no line. The resolver decides, so a local variable or parameter that hides the constant gets no link. An element, as in `Names(0)`, is not linked. Other fields and uses in other files stay out, as in C#.
- The correction covers simple method-local `As New` declarations with a unique class and method. This is a syntax-based check. Full VB.NET compiler binding and overload resolution remain unverified.

### CFML, CFScript and CFQuery

- v29 adds the [three grammars](vendor/cfml/README.md). Files ending in .cfc, .cfm and .cfs can contain components, tags and scripts. CFQuery runs inside query bodies.
- Run `python -B baseline/polyglot.py --cfml` to [replay four files](../../baseline/cfml.json). All 12 nodes and 13 edges matched in three states. The script switched functions, while the call inside SQL kept its original target. Restart parsed zero files.
- Cross-file calls require a unique top-level function. Ambiguous names and shadowed parameters stay unresolved. Malformed bodies defer the whole file. The deep expression test covers native stack use separately from parity.

### Pascal and Delphi

- v28 adds [Pascal grammar sources](vendor/pascal/README.md), unit imports, receiver types, handler resolution and same-directory form links.
- Run `python -B baseline/polyglot.py --pascal` to [replay](../../baseline/pascal.json) a handler change, form deletion and rollback. Rust matched 20 nodes and 23 edges with both forms and 17 nodes and 19 edges after deletion. TypeScript sync missed the restored Drawing.pas to Drawing.dfm link.
- A Lazarus program parsed natively. A Delphi package with `requires` and `contains` and a project with `uses Colors in 'Colors.pas'` triggered fallback. Both cases are covered by `node baseline/decode.cjs --fallback`.

### Erlang

- v27 adds [Erlang grammar sources](vendor/erlang/README.md) and routes modules, headers, escripts and OTP application resources. The parser matches the WASM ABI, state count, symbol names and field names. The original build revision is unknown.
- Run `python -B baseline/polyglot.py --erlang` for [nine files across three states](../../baseline/erlang.json). All 30 nodes and 33 edges matched on initial index and rollback. During the edit Rust omitted one erroneous reference edge. The reference linked `halk:shade` to `chalk:shade` by suffix. Rust requires the complete module name. All other rows matched. Restart parsed zero files.
- Callback hints come from the same syntax tree as declarations. Resolution requires a single behaviour declaring that callback name and arity. It links exported implementations with a cap of 24 targets. Implementations are still selected by name. The reference merges adjacent clauses with the same name, including overloads with different arities.
- Rust uses token locations for calls at column zero, ignores strings and counts binary expressions as one argument. The reference text matcher can differ. Fuzzy spelling and arbitrary dynamic modules remain unsupported.
- The Unicode probe cuts a signature at 200 UTF-16 units inside an emoji. JavaScript retains a lone high surrogate in memory. Both the TypeScript SQLite index and Rust persist U+FFFD.

### Nullable TypeScript constructors

- A constant initialized with a conditional between a named constructor and null can supply a receiver for optional calls. Both branch orders work. Two competing constructors, shadowed classes and type-only imports are excluded.
- The resolver checks the class and instance method against the current snapshot. The compiler confirmed the recovered `router.warm()` at SpannerCG's `src/mcp/engine.ts:249`. The [method audit](../../baseline/method-audit.json) covers every retained target.
- The [strict comparison](../../baseline/source-graph.json) still fails with 1,475 missing calls and 111 missing imports. The separate evidence replay checks the exact graph and audits.

### Solidity

- v26 uses the [pinned parser](vendor/solidity/README.md). Run `python -B baseline/polyglot.py --solidity` for [three graph states](../../baseline/solidity.json). All 17 nodes and 19 edges match both fresh and incremental TypeScript, including the base contract, imported file, event, modifier and local call. Restart parsed zero files.
- Explicit relative imports require the actual project path. The reference can guess by basename when a sibling directory contains a similarly named file. The resolver tests cover missing and duplicate names.
- Receiver ranking remains heuristic. Fuzzy name matching and package remapping are unverified. Parser errors defer, including unsupported file-level events. A 200-unit signature ending within a UTF-16 surrogate pair can differ from JavaScript.

### Nix

- v25 adds a [regenerated Nix grammar](vendor/nix/README.md). The extraction comparison checks ABI, node kinds and field names against WASM. Malformed files defer.
- Run `python -B baseline/polyglot.py --nix` to [replay](../../baseline/nix.json) a switch between two directories and rollback. All 30 nodes and 29 edges matched a fresh index in each state. Restart parsed zero files.
- Static imports link to files. Dynamic expressions and channels stay unresolved. A call to a function found only in a different file stays unresolved.
- The fixture links `config.services.agent.enable` to the nested declaration. Two files declare `ports`, so the ambiguous write stays unlinked. The incremental TypeScript index loses the enable link after edit and rollback. The test checks the exact missing edge.
- A signature clipped inside a surrogate pair at 100 UTF-16 units can differ from JavaScript. Rust substitutes U+FFFD. The fixture does not cover extreme nesting or all module systems.

### Jupyter notebooks

- v63 adds `.ipynb`. The Python of the code cells is read by the extractor and resolver of Python, as one module, so that a cell sees the names of earlier cells and the modules of the project. No module can import a notebook.
- **[Lines](src/notebook.rs)** are those of the `.ipynb` file. Its usual form has one string on one line for each line of a cell. So freeCG puts the Python in place of each string and leaves all other lines empty. Answers show this text too: readable Python with the line numbers of the file, but without the quotes and escapes that an edit of the file needs. Columns count in the Python.
- **Cells on one line.** Some programs write a cell with several lines of Python on one line of the file. No line number could tell them apart, so such a cell is left out. In a notebook that is all on one line, only the file itself is indexed, and cells of a single line.
- **Magics.** `%name`, `!command` and `name?` are left out, also in a block. `files = !ls` still declares `files`. The Python behind `%time` and in a `%%time` or `%%capture` cell is read. Cells of `%%bash` and other languages, and notebooks of another kernel, are left out.
- A cell with syntax errors is left out, so that it does not hide the others.
- **Left out:** outputs, Markdown cells, and notebooks over the 2 MB limit for all files.

### HTML and CSS

- v63 adds `.html`, `.htm` and `.css`, each with [a scanner of its own](src/page/mod.rs) and no grammar. `.scss` and `.less` are not read.
- **[Pages](src/page/html.rs)** declare the ids of their elements and the functions and classes of their scripts, read by the extractor of JavaScript. Code in attributes such as `onclick` is read with them. A page has no node for a tag without an id.
- **[Style sheets](src/page/css.rs)** and `<style>` declare classes and ids of selectors, custom properties, keyframes and layers. A class has one node for each sheet, at the rule that is most about it.
- **[Links](src/resolve/page/mod.rs)** follow what a page loads: `<script src>`, `<link href>`, `@import`, links to other pages, `class` and `id` to selectors, `var(--x)`, `animation-name`, `for`, `aria-controls` and `href="#x"` to elements, and calls to functions of the page and of the scripts it loads. In scripts, `getElementById`, `querySelector`, `classList` and the calls of jQuery link to the pages that load the script and to their sheets, if the string is fixed. A custom element links to the class in `customElements.define`.
- **Addresses.** One that starts with `/` counts from the folder around the page that has the file, if only one has it. Addresses of other sites have no link.
- **Templates of Django, Jinja and Flask.** `{% extends %}`, `{% include %}`, `{% static %}` and `url_for('static', ...)` with a fixed path are followed. A page has the sheets of the template that it extends, and a part those of the pages that include it. A name that a tag makes or touches, as in `btn-{{ kind }}`, is left out.
- **Generated files stay out**, so that documentation and coverage reports do not flood the graph: files with `.min.` in the name, with more than 400 bytes per line on average, with a `generator` in `<meta>`, with "generated by" or "do not edit" in a comment of the first 4 KB, with a footer such as "Generated by <a ...", coverage reports by their title, and sheets with a `sourceMappingURL`.
- **Several sheets.** A class, id, custom property or animation leads to its declaration in each sheet that the page loads, since all of them apply. A sheet that no page loads has only those that it imports.
- **Left out:** any other name that several files declare, such as an id that a script looks up in several pages. Also calls of methods in scripts of a page, `className` of JSX, and sheets that a bundler adds.

### Maven and Gradle

- v64 reads the builds of Maven and Gradle: `pom.xml`, `*.gradle`, `*.gradle.kts`, `*.versions.toml` and `gradle.properties`, with [scanners of their own](src/builds/mod.rs) and no grammar. No build runs. A `pom.xml` keeps its file node and a `.gradle.kts` all that the Kotlin extractor finds. The nodes of the build are added to them.
- **[Maven](src/builds/maven.rs)** declares a `module` with the name `artifact` and the qualified name `group:artifact`, and its properties. The group can come from the parent. `callers` of a module answers what depends on it, by either name.
- **[Links of Maven](src/resolve/builds/maven.rs)** go to modules of the same repository: parents by path or by name, `<module>`, dependencies, `dependencyManagement`, imported BOMs, plugins, and the same in profiles. `${...}` leads to the property in the pom or its nearest parent, as in a build without options. A [profile](src/builds/maven.rs) replaces it only if it is active for sure: `activeByDefault`, or a condition such as `!name`. One that needs an option, a JDK, a system or a file does not. If a profile is active by default and one of the machine could turn it off, there is no link. Inside of a profile its own properties come first. Names of modules with `${...}` follow the same rule, also if several declarations have the same value. If a dependency has a version that the module does not have, Maven takes a release from elsewhere, so there is no link.
- **[Gradle](src/builds/gradle.rs)** declares a `module` for each project in the settings (`:a:b`), a `function` for a task that a script registers or creates, a node for a `project(":a") { }` block, and a `constant` for each alias of a [version catalog](src/builds/toml.rs), such as `libs.versions.okio`.
- **[Links of Gradle](src/resolve/builds/gradle.rs)** follow `project(":a")`, `projects.a.b`, `dependsOn`, `finalizedBy`, `mustRunAfter`, `apply from:` with a fixed path, `includeBuild`, convention plugins and classes of plugins by their ID, `libs.a.b` also inside of a text, and `gradle.properties`. Modules with a changed name, folder or build file are followed.
- **Which kind.** What a module needs is `imports`. Lists such as `<module>` or `dependencyManagement`, properties, aliases and mentions outside of `dependencies` are `references`. A task that runs another one `calls` it.
- **Secrets.** The keys of `gradle.properties` are nodes, their values stay out of the graph.
- **Left out:** libraries from outside, names that are computed, loops over modules, what plugins do in code, and names that could mean several things. A `project(":a")` in a script links from the script or the block, not from the module in the settings.

### PowerShell

- v62 adds `.ps1`, `.psm1` and `.psd1`, read with a [parser of its own](src/powershell/mod.rs). The public grammar failed on `{}`, on one-line `switch`, on `??` and on others. See the [accuracy](../../baseline/accuracy/README.md#powershell-and-bash).
- **Declarations.** Functions, filters, classes with methods and properties, enums and `It` tests of Pester.
- **[Commands](src/resolve/powershell/mod.rs)** match in any letter case. A name means the function of the block or function around it, then of the file, of files that it loads, of its module, and last the only one in the project. A function in a script block, as in a Pester test, is known only there. A common command such as `Get-Item` is never linked across the project.
- **Files.** Dot sourcing, `&`, `Import-Module`, `using module` and the manifest settings `RootModule`, `NestedModules` and `ScriptsToProcess`, with a fixed path or `$PSScriptRoot`. Names in `FunctionsToExport` link to their function. Aliases of the project are followed.
- **Members** go by the type that is written: `[Type]::new()`, casts, typed parameters and properties, return types and base classes. An overload is chosen by the number and the types of the arguments.
- **Left out:** `Invoke-Expression`, commands and paths in variables, and members of values whose type is not written.

### Bash and other shell scripts

- v62 adds `.sh`, `.bash` and `.bats`, with [tree-sitter-bash](https://github.com/tree-sitter/tree-sitter-bash) 0.25.1 (MIT). A file without an extension is read if its first line names sh, bash, dash, ksh or bats. For that the first 1,024 bytes of such files are read, except names like `Makefile` and `LICENSE`. Scripts made by Autoconf and Automake are left out.
- **[Declarations](src/bash/mod.rs).** Functions, `readonly` constants and Bats tests.
- **[Names](src/resolve/bash/mod.rs)** mean the function of the same file, of a file that it sources, of a file that is loaded together with it, and last the only one in the project. A function that a test or another function declares serves no other file.
- **Files.** `source`, `.` and `load` of Bats, and scripts that run others. The path must be fixed or start at the folder of the script, as `$(dirname "$0")` and `${BASH_SOURCE[0]%/*}` do.
- `trap`, `complete -F`, `export -f` and `run` of Bats link to the function that they name.
- If the grammar fails, each function is read alone, so one unknown construct does not hide the rest.
- **Left out:** `eval`, commands in variables, functions passed by name to a function of the project, and names that two declarations fit.

### Perl

- v65 adds `.pl`, `.pm`, `.t`, `.psgi` and files whose first line names perl, read with a [parser of its own](src/perl/mod.rs). Only Perl can read all of Perl. This one keeps apart what is code and what is text: manuals, here-documents, formats, quotes with any delimiter, regular expressions and what follows `__END__`. `.pl` can also be Prolog and `.t` or `.pm` Raku, so the content decides. A file that is not Perl is left out.
- **Declarations.** Packages in both forms, subs, `use constant`, variables of `our`, attributes of Moose, Moo, Mojo::Base and `use fields`, and `class`, `method` and `field` of Perl 5.38. A package is a class if it has parents, roles or attributes or calls `bless`. A sub that takes the object is a method.
- **[Functions](src/resolve/perl/mod.rs)** belong to a package. A name is a sub of the package, or one that `use` or `Module->import` brings in by name, by tag or by `@EXPORT`. Export lists are read as an assignment, with `push`, `Readonly`, `%EXPORT_TAGS`, `Exporter::export_ok_tags` and the lists of `Sub::Exporter`. From v66 on that includes its groups with `default` and `-all`, other names by `-as`, and `as_is` of `Moose::Exporter`, but not its `with_meta`. A sub that a generator makes is linked only if the package declares one of that name. Aliases such as `*name = \&other` are followed.
- **Methods** are looked up as Perl does: the class, its roles, its parents. The class of a value is known from `Class->new`, `$self`, and what subs and attributes return. A method that takes `$class` and makes `$self` gives an object of the class, whatever its name. If not, the methods that are called on the variable tell it, as far as only one method of the project fits. That needs two methods, one of them with a name that few libraries use, or a file that loads no library from outside. Methods that the project also calls on classes from outside are no evidence. This part is a rule of thumb.
- **Files.** `use`, `require`, `do FILE`, `use_ok`, with `use lib` and the folders `lib` above the file.
- A sub that a test declares serves no file outside of the tests.
- **Left out:** `eval` of a string, `AUTOLOAD`, symbolic references, method names in variables, source filters, parents that `import` adds, and subs that a program makes while it runs, such as the keywords of Dancer2.

### HCL

- v62 reads `.hcl` with the grammar for Terraform: Terragrunt, Packer, Nomad and tests of Terraform. `.terraform.lock.hcl` is left out. [Links](src/resolve/hcl/mod.rs) lead from `local`, `var`, `dependency`, `include` and `source` to their block, and from `terraform.source`, `config_path` and `read_terragrunt_config` to a local file or folder.
- No compiler has judged these links. 42 random ones from Terragrunt, bento and an example of live infrastructure were read by hand, and all were right.

### Lua and Luau

- v60 reads `.lua` and `.luau` with a [parser of its own](src/lua/mod.rs), for Lua 5.1 to 5.4, LuaJIT and Luau. The Luau grammar of the reference failed on 120 files of one project. See the [accuracy](../../baseline/accuracy/README.md#lua-and-luau).
- **[Names](src/resolve/lua/mod.rs)** follow the blocks of the language. A field leads to what is assigned to it, through variables, returns, arguments, metatables with `__index`, `extend` functions and instances. The type of Luau or an annotation of LuaLS (`@class`, `@type`, `@param`, `@return`) goes first.
- **[Modules](src/resolve/lua/modules.rs).** `require` takes dotted paths, relative paths, aliases of `.luaurc` and `.config.luau`, and Roblox instances such as `script.Parent.A`. Those follow the `*.project.json` files of Rojo.
- A global has a link only if exactly one declaration fits. A file that sets `require`, `setmetatable`, `assert` or `pcall` does not change what they mean.
- **Left out:** fields with a computed name, names that two declarations fit, `loadstring`, environments set with `setfenv`, and files of Luau with `declare`. A question stops after 20,000 steps, and then has no link.

### Elixir

- v59 adds `.ex` and `.exs`, read with the [grammar of the Elixir team](vendor/elixir/README.md). The reference has no Elixir, so the compiler is the judge. See the [accuracy](../../baseline/accuracy/README.md#elixir).
- **Declarations.** Modules, protocols and `defimpl`, structs, functions, macros, guards and `defdelegate`, callbacks, types, module attributes and ExUnit tests. All clauses of a function are one symbol, and `f/1` and `f/2` are two. With default arguments one symbol has several arities. `schema` of Ecto counts as a struct.
- **[Names](src/resolve/elixir/mod.rs)** are looked up by arity. A pipe adds an argument, a `do` block too. `alias` and `import` hold until their block ends. A name without a module is a function of the module around it, or of an import.
- **`use`** links to the module. The imports, aliases and behaviours that its `__using__` quotes are followed. So are `use Web, :html`, `unquote(helpers())` and the `using` of ExUnit.
- **Links.** Calls, captures, struct literals, types in specs, `@behaviour`, and from a function with `@impl` to the callback. A call of a protocol leads to the function of the protocol, not to an implementation. If a module does not write the function that is called, as with `Repo.get`, the link leads to the module.
- Code in `~H` templates is read, with components such as `<.button>`. Files with `.heex` and `.eex` are not indexed.
- **Left out:** `apply` and `module.f()` with a variable, functions that a macro or a loop makes, calls without a module inside of `quote`, routes of Phoenix, and names that two declarations fit, such as a function in both branches of an `if`. Module attributes have no links.

### Emacs Lisp

- v64 adds `.el`. The files `*-pkg.el` and `*-autoloads.el` are left out, since package managers write them. The reference has no Emacs Lisp, so Emacs is the judge. See the [accuracy](../../baseline/accuracy/README.md#emacs-lisp).
- **[A reader of our own](src/elisp/read.rs)** takes the s-expressions apart: texts, characters such as `?\(`, comments, quotes and vectors. If a list does not close, each `(` at the start of a line begins a new form, as Emacs assumes it too. So a broken form hides no other.
- **Declarations.** Functions, macros, generic functions and methods, variables, constants, options, faces, groups, modes, aliases, ERT tests, and the commands of Transient. A `cl-defstruct` or `defclass` is a type, with the functions that it makes: constructors, predicate, copier and accessors.
- **[Names](src/resolve/elisp/mod.rs)** of functions and variables are looked up apart, since a name can be both. Parameters hide a global variable. A name that `let` binds is the global one if the file, or one that it requires, declares it with `defvar`, because such a variable is dynamic.
- **Files.** The own file comes first, then the file that `declare-function` or `autoload` names, then what `require` loads, also through other files. After that a name counts if one file of the project declares it and it starts like the name of that file, as `magit-diff-show-or-scroll` does in `magit-diff.el`. Where two fit there is no link.
- **Quoted names** are linked where a function, variable, type or face is expected: in `mapcar`, `add-hook`, `advice-add`, `define-key` and others, and as an argument of a function of the project whose parameter is named so, such as `predicate` or `sort-fn`. A name in other quoted data has no link.
- **Macros of the project.** A use inside the arguments counts only if the macro evaluates that argument. This is certain if its `(declare (debug ..))` says `form` or `body`, or if its backquoted text puts the parameter where code is evaluated. All else in the arguments is left out, and only the use of the macro itself is linked. Macros of other libraries are read as if they were functions.
- **Left out:** functions, hooks and keymaps that a macro makes under a name of its own, such as `NAME-hook` of a mode, and names built at run time, slots in `oref` and `slot-value`, commands in the vectors of `easy-menu-define`, and code in Org files.

### Haskell

- v61 adds `.hs` and `.lhs`, read with [tree-sitter-haskell](vendor/haskell/README.md). The reference has no Haskell, so GHC is the judge. See the [accuracy](../../baseline/accuracy/README.md#haskell).
- **Declarations.** Modules, functions, values and operators, data types, newtypes, constructors, fields, synonyms, type and data families, classes with their methods, instances with theirs, pattern synonyms and foreign imports. All equations of a name are one symbol, with the signature above them. A type is a struct, or an enum if it has several constructors. A class is a trait, and an instance is a class named after its head, such as `Show (Tree a)`.
- **Local functions** in `let` and `where` have a node if they take arguments. A local value has none, and its code belongs to the function around it.
- **[Names](src/resolve/haskell/mod.rs)** are looked up through the import and export lists: `qualified`, `as`, `hiding`, `T(..)`, `module X` and re-exports. Names bound by patterns, `do`, guards and comprehensions hide the others.
- **Records.** Construction, update, patterns, puns and `C{..}` link to the field. The constructor says which one, if several records share a name.
- **Modules** are searched in the `hs-source-dirs` of the part of the package that has the file, then in its library, then in the packages of the repository that it depends on. [Both `.cabal` and `package.yaml`](src/haskell/cabal.rs) are read.
- A method leads to its class, because the instance depends on types. The method of an instance has an `implements` link to the method of the class.
- **Left out:** what Template Haskell makes, declarations in `[d| |]`, `r.field` with `OverloadedRecordDot`, and names in pragmas. After `#if`, the grammar reads the first branch only. A name that the other branch declares or imports too has no link. A name that two open imports could give has none either. `.hsc` and `.hs-boot` files are not indexed.

### Lean

- v54 adds Lean 4. The reference has no Lean, so there is nothing to compare the graph with but the compiler. See the [accuracy](../../baseline/accuracy/README.md#lean).
- Lean has no fixed grammar: a file can declare notation and use it in the next line. [tree-sitter-lean](https://github.com/Julian/tree-sitter-lean) eb87b4b read 28% of the files of Batteries, 21% of Aesop and 9% of 294 files of Mathlib without an error. It kept 93%, 73% and 88% of their declarations, and its tables add 8 MB to the program. So [a scanner of our own](src/lean/mod.rs) reads the commands of a file by the words that start them, and [the names in terms and proofs](src/lean/terms.rs) without a syntax tree. What it does not know in one command never reaches the next, so a file has no syntax errors.
- Theorems, definitions, axioms, instances and aliases are functions, a structure is a struct, a class a trait and an inductive type an enum with its constructors as members. An instance without a name is shown as `instance` and its type.
- [Names](src/resolve/lean/mod.rs) are looked up as the compiler does it: outwards through the namespaces, `open` in all its forms, `export`, what the imports make visible, and local names first. Where two declarations fit there is no link.
- `x.f` is linked where the type of `x` is written: in a binder, in the result of a declared function, in a field, or through notation that the program declares. Lean infers most other types, and those uses have no link.
- `@[to_additive]`, `@[to_dual]`, `@[simps]`, `@[reassoc]`, `@[elementwise]` and `@[ext]` make declarations that no file shows. A use of one leads to the declaration with the attribute. From v69 on, a search for a name that `to_additive` or `to_dual` makes finds that declaration too, since its comment gets a line with the name. The [words that Mathlib translates](src/resolve/lean/translate.rs) come from its source.
- From v58 on, a Lean declaration does not make the same name in another language ambiguous.
- In a Verso document only the Lean blocks are read after `#doc`.
- If Lake has built the project, the [`.ilean` files](src/lean/compiled.rs) in `.lake/build/lib` add the links that only elaboration finds. The strategy of these links is `compiler`, with confidence 1. They need no setting, and without a build nothing changes.
  - The target is looked up by its full name in the current files, so it is found after it moved, and one that is gone has no link. Where the compiler named something, our own way does not guess as well.
  - The facts of a file are used only while they fit it. Lake's `.trace` has the hash of the source that the compiler read. After an edit the file is read in our own way until it is built again, and the others keep their facts. Modules from `lake exe cache get` do not record that hash. Those are used if the file is not newer than its trace and each recorded place still holds a whole name.
  - A damaged file, one that is not the one of its trace, and an unknown version count as missing. Known are the traces and versions 5 and 6 of Lean 4.31 to 4.38.
  - An unchanged file keeps its facts when something that it imports changes, until Lake builds it again. A name that would mean something else by then can keep its old link if the old target still exists.
  - Not used: builds in another directory than `.lake/build`, and Lean's own repository, which has no such traces. A constant that a macro or an attribute made has no link if its name does not lead to a written declaration.

### SQL

- v57 types callback parameters in [TypeScript and JavaScript](#typescript-and-javascript) from their context.
- v56 adds `.sql` files. The reference does not index them, so a database is the judge. See the [accuracy](../../baseline/accuracy/README.md#sql).
- The dialects differ in quotes, strings, comments, bodies and what ends a statement, and one project can have several. A grammar reads one of them and loses the rest of a file after a statement that it does not know. So [a scanner of our own](src/sql/mod.rs) looks for the words that start a declaration, and what it does not know ends with the statement. It reads PostgreSQL with psql commands, SQLite, MySQL and MariaDB with `DELIMITER`, SQL Server with `GO` and `[names]`, and the backticks of Spanner and BigQuery. Rows of `COPY` and `INSERT` are skipped.
- **Symbols.** A table or view is a struct with its columns as fields. Functions, procedures, aggregates, triggers, rules and events are functions. An enum type is an enum with its values, a composite type a struct, and a domain a type alias. Indexes, policies and named foreign keys of a table in another file are properties, sequences variables and schemas namespaces. The qualified name has the schema if the file states it: `shop::orders::id`. Temporary tables and indexes without a name are no symbols.
- **Links.** A function that is used gives a call, all else a reference: foreign keys, types of columns and arguments, defaults, queries of views, bodies in SQL, PL/pgSQL and T-SQL, and constant texts that `EXECUTE` runs. Outside of a declaration the file is the source, and never for its own tables.
- [Names](src/resolve/sql/mod.rs) of CTEs, aliases, temporary tables, variables and columns never lead to a table. The files nearest to the use count, its own first. Where two declarations are left, there is no link. Overloads are told apart by the number of arguments.
- **Migrations.** Files and folders with numbers are read in their order. A migration means the declaration that was in force when it ran, or the `CREATE OR REPLACE` that replaced it later, up to the next `DROP`. A table that got a new name leads to its `CREATE TABLE`. Down migrations count only if nothing else declares the name. Each `CREATE OR REPLACE` is a symbol of its own. `ALTER TABLE t ADD COLUMN c` makes a field `t::c`, in the table if it is in the same file and in the migration if not.
- `freecg_explore` also reads the start of each SQL statement, such as `CREATE TABLE`. So "where are the PostgreSQL tables created" leads to the schema files.
- **Left out:** names in SQL that another language holds as a text, what `\i` and `SOURCE` include, packages of Oracle, `ref()` of dbt, names that a program builds, the targets of `GRANT` and `COMMENT`, and `KEY` inside a MySQL table. Files over 2 MB are not indexed, as in all languages.

### Terraform

- v24 adds native Terraform extraction and local resolution. See the [grammar source and regeneration instructions](vendor/terraform/README.md). The decode test compares ABI, node kinds and fields with WASM. Malformed input defers.
- `python -B baseline/polyglot.py --tf-source` matched [250 nodes and 805 edges](../../baseline/tf-source.json) across the 11 pinned Terraform files. Restart parsed zero files.
- `python -B baseline/polyglot.py --terraform` matched [17 nodes and 24 edges](../../baseline/terraform.json) before, during and after a switch between two modules with identical contents. The fixture includes nested tfvars and OpenTofu locals. PostgreSQL ingestion verifies a single stored body for identical committed bytes.
- Module hints are transient. Extraction cache hits reread and verify Terraform bytes to avoid storing defaults. The cost is unmeasured.
- Resolution stays within the selected directory. A unique sibling match alone is insufficient, even when the reference accepts it. Remote modules and dynamic paths remain outside this check.

### Delphi forms in the cache

The v23 cache scope includes Delphi form paths. The [language audit](language-audit/README.md)
tracks outstanding grammar dependencies. Run `node baseline/decode.cjs --fallback`
for ordered component, edge, position and handler checks and
`python -B baseline/polyglot.py --forms` for [graph replay](../../baseline/forms.json).
Initial and edited graphs each had seven nodes and five containment edges,
with three nodes and two containment edges after deletion. Rollback restored
the original graph. Restarts parsed zero files. The PostgreSQL test accepts
`--forms` with the other Git ingestion flags. Add `--pascal` to include units and handlers.

The combined v22 walk reuses the factory cursor to collect field hints.
The v21 cache identity stays valid. Both normalized extraction and the full
hint digest matched across all 218 inputs, as did the two graph digests and
compiler audits. A depth limit discards partial results for both hint sets.

| Windows release comparison | Prior median | Combined median | Faster pairs |
|---|---:|---:|---:|
| [v21](../../baseline/syntax-v22.json) | 607.9 ms | 567.9 ms | 11/12 |
| [v20](../../baseline/syntax-v20-v22.json) | 568.4 ms | 571.4 ms | 6/12 |

Compared with v21, median private bytes dropped by 16 KiB and median peak
working set grew by 54 KiB. The combined walk retained all 200 corrections
with mixed timings against v20. Each comparison includes a rotating raw
control. To repeat, save release syntax_cost executables from 742a3ef and
6d41c9e as syntax_v21.exe and syntax_v20.exe, then rebuild the current probe.

```powershell
python -B baseline/syntax_cost.py --previous rust/target/syntax_v21.exe --pairs 12 --output baseline/syntax-v22.json
python -B baseline/syntax_cost.py --previous rust/target/syntax_v20.exe --compare-hint-changes --pairs 12 --output baseline/syntax-v20-v22.json
```

v21 declines 200 incorrect exact-name links. The compiler identified both
the constructor and the method in the standard library for 170 Map, 22 Set
and 8 WeakMap calls. All 3450 compiler-confirmed exact targets remain.
Of 326 shared standard-library errors in v20, 120 remain at v35. The strict comparison counts every correction
as a difference. CI runs `python -B baseline/source_graph.py --check-evidence`
to compare the full sorted edge digests, restart result and recorded
compiler audits without rewriting evidence. The default command still fails
on any difference.

The kernel only marks calls through directly initialized instance fields.
It rejects conflicting bindings, mismatched type annotations, inconsistent
reassignment, ordinary nested functions and repeated method names sharing
a source position. It cannot prove runtime identity across dynamic mutation,
subclass overrides or project-wide declaration merging. An ambiguous chain
in SpannerCG's src/extraction/tree-sitter.ts line 4571 remains unchanged.

The [v21 cost probe](../../baseline/syntax-v21.json) compared six rotated
runs per mode on Windows. The median with hints increased from 574.9 ms on
6d41c9e to 593.6 ms, slower in five pairs. Raw extraction took 459.7 ms.
Median private bytes changed from 64,362,496 to 64,176,128, and peak working
set from 67,764,224 to 67,688,448. The small memory differences do not
establish a saving. The extra syntax walk is a candidate for optimization.
Build the prior revision's release syntax_cost example separately, then run
the current release probe with the path to that earlier executable.

```powershell
python -B baseline/syntax_cost.py --previous rust/target/syntax_v20.exe --compare-hint-changes --output baseline/syntax-v21.json
```

v20 binds a nested factory by lexical scope, name and declaration line.
A nullable imported return such as `Promise<import('./api').Client | null>`
now resolves relative to the factory file. This identifies the method target
without proving a null check was performed. A test changes, removes and
restores the provider without reparsing the caller and checks parameter
shadowing. The three restored calls are RepoRouter.resolve, RepoRouter.open
and RepoRouter.listRepos. The compiler confirms 413 retained instance-method
links and supports 14 more still missing.

In v20 the [exact-call audit](../../baseline/call-audit.json) checks receiver and
target positions for calls both engines linked. Of 861 sites where the
compiler reported another declaration, 49 point to the same function value,
32 share the same binding and 158 point to a declared implementation.
The remaining 622 need investigation. A separate 326 calls bind to standard
library declarations, including 185 through fields initialized with `new`
without an explicit type. One correctly matched call has that same receiver
shape. Dropping every such call would lose a correct edge. Run
`node --test baseline/call-analysis/index.test.cjs` for classifier tests.

v19 recognizes an uninitialized `let` with an explicit
`Awaited<ReturnType<typeof Owner.method>>` annotation. The resolver looks up
the static method and its declared result in the current snapshot. This
recovers three compiler-confirmed calls in SpannerCG's src/bin/codegraph.ts across
branches that initialize the same variable. The syntax hint assumes the
standard utility types and does not check definite assignment or custom
type aliases. The loader edit fixture switches from direct initialization
to this annotation, renames the called method and then rolls back.
At v19 all 410 retained instance-method links agreed with the compiler,
which supported 17 links missing from that revision.

The import audit groups missing built-in imports by specifier and target.
All 111 refer to Node's `fs`, while the reference targets a local constant
in src/utils.ts at line 439. These remain in the strict difference count.
Run `node --test baseline/import-audit/index.test.cjs` for the classification
fixtures and see [import-audit.json](../../baseline/import-audit.json) for
the pinned counts.

The reference contains 5395 nodes and 19712 edges. v4 recognizes type-only
named imports. An initial approach reported 58 additional import edges
with different metadata. The TypeScript import mapper treats an unaliased
inline type differently from an alias or a clause-level type import.
For that inline form v4 requires a unique name match corroborated by the
export. A type-only binding cannot authorize a runtime call. The scope
change invalidates older checkout keys and CI fingerprints.

v5 adds named import resolution for references, constructors and
inheritance, callback metadata, lexical restrictions on nested functions
and exact-name ranking for the script family. The first local import node
wins for repeated module specifiers. Exact-name ties preserve the candidate
order from the path-sorted snapshot. The reference lookup order can vary.
The native ambiguity limit is fixed at the upstream default of 500 to
keep graph identity independent of environment variables. The TypeScript
override is outside the tested configuration. A new cache scope prevents
reuse of old results. The new link fixtures matched 31 nodes and 43 edges
before edits and 30 nodes and 42 edges after edits, including restarts.

### v6 receiver and re-export evidence

The v6 checkout collects local type hints from parameters, annotations and
constructors on cache misses. It uses line-based patterns and function
ranges. Comments, strings, shadowing, nested scopes, long generated lines,
inheritance and overloads can defeat this heuristic. The raw kernel format
is unchanged. Named relative re-exports are followed for up to 32 lookup
steps with cycle detection. Wildcard exports and packages remain open.

The methods fixture redirects a named re-export from m10mcore.ts to
m10malt.ts. The unchanged m10mconsumer.ts import and call both reached the
new target in Rust and fresh TypeScript. Pinned TypeScript sync retained
the old target on both edges. baseline/recovery.py compares the complete
row multisets and records this exact upstream difference under
methods_edits.sync.edges.verified_stale_targets. It rejects any additional
difference and requires full Rust agreement. Both native states matched
fresh indexes with 31 nodes and 42 edges before edits and 32 and 46 after.

The pinned comparison now also runs baseline/method-audit.cjs with the
installed TypeScript compiler (5.9.3 in this run). This separate check
matches property call sites by file, line, UTF-16 column and member. It
compares the resolved signature declaration file and line to the graph
target range. It uses the same isolated 218 sources with standard libraries,
without project config or external packages. This is static evidence.
Interface declarations can differ from runtime implementations.

| Instance-method group | Same declaration | Standard library | Other declaration | Unresolved |
|---|---:|---:|---:|---:|
| Retained 0.8 and 0.9 | 353 | 0 | 0 | 0 |
| Reference 0.65 and 0.7 | 74 | 829 | 287 | 28 |

The [weak matching experiment](../../baseline/method-audit-weak.json)
added 512 matching edges using unique method names or word overlap. Of
those, 319 resolved to standard-library signatures, 112 to other project
declarations, 17 lacked a signature and 64 agreed. Removed those rules
from the default path. The [updated audit](../../baseline/method-audit.json)
still evaluates all 1571 reference method edges. The v6 result had
74 supported misses among 1218 omitted method guesses.

### v7 factory receivers

The native checkout uses the existing syntax tree to collect const bindings
initialized by direct factories, including awaited promises and relative
literal dynamic imports. The cache stores the callee and site. Resolution
consults the current provider declaration and its explicit return type each
time. A method-name or word-overlap heuristic can reproduce the reference
score only when it selects the same method as the return-type lookup.
The legacy Node tables and raw decoder output remain unchanged. The
reference-only extractor does not generate the additional syntax hints.

The factory fixtures check that changing the provider alone redirects the
consumer call from FirstParcel::deliver to SecondParcel::deliver. Both
states matched fresh TypeScript with 28 nodes and 40 edges, including
the reopened native graph. Run the tests of the walkers on their own with:

```powershell
cargo test --manifest-path rust/Cargo.toml --offline --locked --release -p freecg-extraction --lib tsjs::factory
```

The compiler check now requires target name, file and exact starting line
and column. The replay fails on any retained instance-method disagreement.
Of 1571 instance-method sites, all 398 retained calls agreed, including 45
new factory results. The 1173 missing calls split into 829 standard-library
declarations, 287 other project declarations, 28 without a resolved
signature and 29 at the same declaration. See supportedMisses in the audit
for the remaining receiver expressions. The full gate still counts every
difference, with 18278 of 19712 edges matching and no extra edges.

This is static evidence for the pinned corpus. Overloads, generic type
parameters, default imports using aliases, wrappers around dynamic imports,
mutable assignments and unions require further coverage. Factory evidence
is skipped beyond 250000 syntax nodes or depth 256 and output strings are
budgeted at 8 MiB. The 8 MiB budget does not cap total memory.

### v8 import evidence

Run `python -B baseline/source_graph.py` to regenerate the compiler audits
and the strict graph report. It exits 1 while any graph difference remains.
The new resolver checks named re-exports against both the module chain
and the reference ranking. Class methods no longer mask file imports.
Default type imports with matching names require syntax evidence of a
default export. The cache scope changes to native-ts-js-luau-v8 and its
local fallback counterpart. No changes to the raw extraction tables.

The pinned graph gains 63 imports, 21 references and 7 calls. TypeScript
5.9.3 independently agrees on the declarations of 1454 matched import
edges. Another 666 matched edges point at local import nodes by design.
Of 116 missing imports, 111 reference external fs and five have compiler
support. These include two ResolutionResult sites through a star export,
two ambient web-tree-sitter declarations and a separately exported constant.
See baseline/import-audit.json. All compiler audits use an isolated
program without project configuration or installed ambient types.

The new fixture imports Foo from ./foo and then ./alt. The original
indexer chooses alt.ts in both states. Rust follows the explicit path.
The test records both raw graphs' differing import and type reference
targets, checks the chosen declaration against the compiler in both states,
and requires every other row to match. Aliased defaults and modules
without native syntax hints still need work.

### v9 exports and call audit

The native and local fallback cache scopes advance to v9. On a successful
native parse the resolver reads direct star exports, unaliased local
export lists and bare ambient modules from the same syntax tree.
Star traversal limits the pending and processed modules to a combined
budget of 32, rejects distinct destinations and terminates on cycles.
A named export overrides stars. A declaration reached through multiple
paths is one destination. Ambient matching is limited to .d.ts module
body lines with an explicit export. Aliases, merged modules, type-only
stars and module augmentation still need coverage.

The pinned graph recovers five imports, four references and one
constructor edge. All 1459 matched import declarations agree with
the compiler. The other 666 matched import edges are local import nodes.
All 111 outstanding imports refer to the external fs module. Redirecting
starBridge.ts changes both the import and the call in starConsumer.ts in
Rust and fresh TypeScript. TypeScript sync keeps both old destinations.
See baseline/recovery.json for the full rows.

The separate baseline/call-audit.json checks non-instance calls using
the compiler signature and declaration start, allowing export modifiers.
All 1641 matched import calls and 57 qualified calls agree. Among 4818
matched exact-name calls, 3450 agree, 362 resolve to standard-library
signatures, 901 point to other declaration positions, 104 have no signature
and one site is ambiguous. Different declarations can include overloads,
callback types or implementation versus signature differences. Do not
treat every discrepancy as a proven wrong target. One confirmed error
is SpannerCG's src/ui/shimmer-progress.ts line 120. Both graphs bind a Promise resolve
callback to the unrelated Astro resolver in SpannerCG's src/resolution/frameworks/astro.ts
line 58. The four missing import calls use library signatures, all 39 fuzzy
misses have different compiler locations and six synthetic interface calls
have no direct call site. The graph comparison still fails on any mismatch.

### v10 callback bindings

The native syntax walk now distinguishes direct parameters from other
lexical bindings, including across closures and with default values.
The resolver leaves these calls unresolved. A caller may supply a different
function at runtime. Destructuring remains separate because a dynamic
import can supply actual exported functions. The cache scope advances
to v10. The raw kernel and reference extraction contracts stay unchanged.

The new fixture removes only the spurious edge at callbacks.ts line 8.
Line 16 retains its edge. Renaming the parameter restores the line 8 edge
and the restarted graph agrees. The strict pinned graph now has 76 more
differences. All 76 are direct parameter calls according to TypeScript
5.9.3, including 36 library signatures and 40 other declarations.
The 3450 compiler-supported exact matches survive, including runInstaller.
The remaining 326 shared library signatures are member calls. The 861
other positions include 717 member and 144 variable calls. See
baseline/call-audit.json for the binding breakdown.

#### Native syntax cost on Windows

```powershell
cargo build --manifest-path rust/Cargo.toml --release --offline --locked -p freecg-extraction --example syntax_cost
python -B baseline/syntax_cost.py
```

Six alternating raw and enriched process pairs use the pinned 218 files
in memory. See baseline/syntax-cost.json. Median extraction time rose from
472.2 to 589.7 ms (+24.9%). Median private bytes with results retained
rose by 1.17 MiB and median process peak working set by 1.25 MiB.
All twelve outputs had the same digest after removing timing, timestamps
and internal hints. Both paths deferred SpannerCG's src/db/spanner-push.ts.
This measures all native syntax hints together, including factories,
exports and parameters. Timing excludes input, serialization, fallback,
graph resolution and storage. Memory includes input and process overhead.
Profile the extra syntax walk before claiming a net speedup.

#### Cursor optimization with unchanged v10 semantics

A temporary phase timer over two runs attributed 110 ms per corpus
to walking syntax and 1.7 ms to evaluating collected calls. The new
walk keeps a single tree cursor and ancestor chain, skips leaf nodes
and reuses parent information for variable declarations. Tests exercise
1000 sibling blocks and the depth cutoff.

For the paired Windows run, the pre-change probe was built with the
same full digest logic and saved locally in the ignored target directory.
Use the pre-v18 probe and a saved earlier binary for the three-way run. The v18 raw digest includes the newly supported file.

```powershell
python -B baseline/syntax_cost.py --previous rust/target/syntax_v10.exe --output baseline/syntax-paired.json
```

Six runs per mode rotate and reverse order. Median times were 472.0 ms
raw, 593.6 ms with the previous walk and 560.2 ms with the new walk.
The new walk won all six pairs. Median peak working set fell from
67399680 to 66617344 bytes. Raw and enriched rows match after stripping
hints. Full enriched digests including hints also match across both
implementations after removing timestamps and timing. This covers the
218-file corpus with the same one deferral. It excludes end-to-end indexing.

### Investigated examples at the pinned revision

- In SpannerCG's src/context/index.ts, findRelevantContext creates nodes as a Map on
  line 449. The reference attributes nodes.set on line 1198 to the unrelated
  LRUCache.set in SpannerCG's src/resolution/lru-cache.ts with confidence 0.7. Treat
  method-name-only matching as a hypothesis requiring receiver checks.
- In SpannerCG's src/ui/shimmer-worker.ts line 10, the module specifier fs in the
  writeSync import resolves to a function-local fs binding at src/utils.ts
  line 439. The binding is not the imported Node module declaration.
- In SpannerCG's src/extraction/index.ts the named import on line 36 and later
  re-export on line 2956 both mention isSourceFile. v6 resolves the call
  on line 1234 to SpannerCG's src/extraction/grammars.ts via the local import.

### v17 typed lazy imports

A module helper must return the same relative literal import as its
declared Promise type. The supported body is a single return, optionally
wrapped in a try with a non-returning catch. The kernel rejects a shadowing
parameter, mismatched module or finally block. The resolver rebinds the
default class and static method from the current snapshot. Inferred
receiver links still require a matching declaration and reference score.
Arbitrary wrappers, computed module names and runtime reassignment remain
outside this evidence.

The pinned project recovered eight calls. Of 1,571 instance-method links,
all 406 retained targets agree with the TypeScript compiler. Among the
remaining 1,165, the compiler reports 829 standard library targets,
287 other declarations, 28 without signatures and 21 supported misses.
The full comparison still exits with status 1.

To reproduce the cost probe, build the release syntax_cost example on
fa450bd, retain its executable under rust/target/syntax_v16.exe, rebuild
the example on b451049 and run the following from the repository root.

```powershell
python -B baseline/syntax_cost.py --previous rust/target/syntax_v16.exe --compare-hint-changes --output baseline/syntax-v17.json
```

Across six rotated pairs the medians were 473.9 ms raw, 550.8 ms with
the prior hints and 544.8 ms with the new hints. Two pairs were slower.
Private memory rose from 63,696,896 to 63,959,040 bytes and peak working
set rose from 67,203,072 to 67,483,648 bytes. The normalized raw digest
matched across all runs. The two hint digests were individually stable
and distinct as expected. This measures extraction only.

### Threads and memory

`value::Value` stores decoded files instead of `serde_json::Value`: 16 bytes a value, short strings inline, equal strings and key lists of a file shared. Lists and objects read from the cache are in one block each, and the first change gives them the form that can grow. The cached text is unchanged.

`resolve::links` runs on several threads. Files of a language without memory between sites run in small groups. A resolver that remembers types runs on one thread, because its limits can make a result depend on what it already knew. Those that run on several record whether an evaluation met itself or a limit. Sites in a cycle are resolved again in order, and any limit repeats the whole language on one thread. Go, C, Python and others do the same with `Resolver`. PHP forgets the types that it found out before each file. Ruby and Lua stay on one thread. A new resolver with a memo belongs in `Engine` unless it gives the same guarantee.
