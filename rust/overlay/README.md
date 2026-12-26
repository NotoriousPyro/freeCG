# Shared local graph

Enable the native feature on freecg-overlay. The checkout module is
experimental. See ../extraction/README.md for the language inventory and fixture coverage. The extractors
and resolver support a subset of their semantics.

## Lifecycle

1. Supply an existing private local cache directory outside all checkouts,
   an unused private backup path outside that directory and the repository,
   and a configuration identifying the extractor and resolution version.
   Change the configuration when those semantics change.
2. Call checkout::bootstrap for the chosen baseline checkout. The first
   writer reads the exact HEAD tree using Git plumbing, hashes the raw
   committed blobs, extracts and resolves the slice, and writes the existing
   SQLite schema. It validates the backup before immutable publication.
   The caller owns the separate backup. Subsequent hits use the published
   copy. Local edits and untracked files never enter the committed baseline.
3. Call Checkout::open with the desired checkout and the baseline checkout.
   A matching HEAD gets its own cached baseline if available. Otherwise
   the fallback must be from the same clone. Differences are computed from
   actual bytes, so checkout filters and line endings may cause extra work.
4. Call sync and retain the returned Snapshot for the full query. Use its
   reader and IDs together. The entire View identifies a generation. Its
   numeric component alone cannot identify a private checkout. Rediscover
   on WrongView and retry after concurrent edits on Conflict.

## Recovery and scope

A clean checkout reads the baseline directly. Dirty views use a separate
WAL database per checkout. Each transaction writes replacement nodes,
tombstones, both adjacency directions and a checksum. Older readers keep
their SQLite read transactions. A matching view reopens after a process
restart. A mismatched checksum rebuilds the delta. A private database
that cannot be opened for writing can fall back to memory. Check the
volatile flag. Unsafe paths and unverifiable baselines fail closed.
The system assumes a trusted cache directory and cooperating writers.
There is no automatic eviction of old extraction records.

## Commits and branches

A baseline is a whole database, so `Checkout::attach` writes one only if it has to.
It takes the baseline of HEAD, else the nearest one of the same clone and extraction
settings, compared by Git blob IDs. The files that differ become part of the private
delta, as uncommitted edits do. `Checkout::follow` does the same in a running process
and keeps the open baseline. A new baseline is built if there is none, if the settings
or the extractor changed, or if more than 5% of the files (and more than 20) differ.
A new database is moved into the cache, not copied.

The delta is keyed by content, not by commit: a commit of the edits in view writes
nothing. Another view rewrites only the rows that differ.

Each worktree notes its baseline (`worktree-*.uses`). Opening a checkout removes the
baselines of the clone that no existing worktree uses. Every reader holds a shared lock
(`.use`), and a locked baseline stays. A baseline of a live worktree's HEAD also stays,
because older versions leave no note. That does not hold for one with facts of a Lean build.

Nodes, links, file lists, counts and run-time names equal those of a full build, see
`tests/commits.rs`. Full-text scores of replaced symbols use the word statistics of the
baseline, so the order of nearly equal search results can differ, as after an edit.

### What a new process reads

On Linux and macOS a scan keeps the digest, size, times and number of each file in
`overlay-*.seen`, if it had to read 256 files or more. The next process reads only files for
which one of these differs, or that were changed less than 2 seconds before they were read.
Setting the time of a file back changes another of its times there. Windows gives no such time,
so there a new process reads every file once, as before. Within one process the same rule
always held.

The baseline has a checksum, and each process read all of it to compare. The first one now
writes the size, times and number of the database to `freecg-v1-*.checked`, and it is read
again only if they differ. So an error of the disk that changes the database later is found by
SQLite or not at all.

A project of 4,096 files or more also keeps its links on disk
(`checkout/links.rs`): those of the baseline in `freecg-v1-*.links`, written with it, and those
of the last view of a checkout that linked all files in `overlay-*.links`. The first edit in a
new process starts from the one that has the same files, with at most 5% of other content, and
then goes on as [between edits](#keep-links-between-edits). A node is stored as the place of
its file and its place there, so the ids come from the parsed files. A damaged file, or one of
another baseline, is left aside and all files are linked. Large Lean projects do not need it.

### Lean builds

The Lean compiler writes an `.ilean` for each module, in a directory that Git ignores. So one
commit has several graphs: with no build, or with different ones. The inventory tells them
apart. The entry of a file that has fitting facts is its digest with a mark, `+` or `~` and
the hash of the `.ilean` that Lake recorded. Parsed files, views and baselines use the entry
as their key, and a baseline with facts also has a digest of all of them in its identity
(`IdentityKey.build`). Without a build all keys are the ones of before. Worktrees with
different builds share a cache and never each other's facts, and equal ones share a baseline.

A scan looks at the size and time of the `.trace` of each Lean file and reads only those that
changed. What they said is kept in `builds-*.json` next to the overlays, so a new process does
not read them all. The `.ilean` itself is read when its file is parsed, and must have the
recorded hash. A few new facts are a difference to the baseline, as an edit is. If more than
one in 20 files got others, the checkout is opened again with a new baseline, but not while
Lake still writes: only after a minute without a new trace. The view of a commit
(`committed`) uses no facts, so it is the same everywhere. In a built project it needs a
baseline of its own.

### Library jars

[Jars of Java, Kotlin and Scala libraries](../extraction/README.md#library-jars) change links
too. The first file of these languages in the inventory gets the mark `^` and a hash of what
all jars declare. A new jar is then a change like an edit of that file, and a baseline with
jars has the hash in its identity. Without jars all keys are the ones of before.

A scan looks at the size and time of the jars in use, and reads a changed build file at once.
It looks for jars that were missing every 10 seconds at most, so links can come that much
later than a download. What a jar declares is kept in `jars/*.sig` in the cache and removed
after 60 days without use. The view of a commit and a team server use no jars: their graph
must follow from the commit alone.

| TypeORM, 3,660 files | Before | After |
|---|---:|---:|
| First index | 392 MB written | 277 MB |
| Commit of one file | 231 MB | 0.1 MB |
| Commit of ten files | 231 MB | 0.6 MB |
| Commit of the edits in view | 231 MB | 0 MB |
| 14 real commits in a row, average | 231 MB | 2.4 MB |

The extraction cache is keyed by clone, configuration, path and bytes.
A rename may require fresh extraction because paths enter symbol IDs.
Git enumeration and source hashing still scan the selected inventory.

## After an edit

An open `Checkout` keeps the decoded files of its last view, so the next one
parses only what changed. All references are then resolved again, on several
threads. A new declaration can change links in files that never named it, so links are only
[kept](#keep-links-between-edits) in large projects and after edits that other files cannot see.

The new graph is compared with digests of the baseline: one per node, and one
sum per edge list. Lists have a total order, so equal sums mean equal lists.
Only what differs is written. The baseline is read once per process, at the
first edit. This and decoding all files make that edit slower than later ones.
The decoded files stay in memory. For VS Code (17,000 files) that is about
1.3 GB after the first edit, and nothing before it.

A second scan runs next to the work and must find the inventory of the first.
Content is only used if it has the digest of that inventory.

`tests/incremental.rs` applies random edits to a small repository and compares
every view with a fresh index. For real repositories run

```powershell
cargo build --release --manifest-path rust/Cargo.toml -p freecg-overlay --all-features --example differential
python baseline/differential.py rust/target/release/examples/differential.exe SCRATCH --steps 150 REPO...
```

It edits a checkout and a linked worktree with one cache, restarts, switches
commits and lets a second reader open the same checkout at the same time.

The native bootstrap uses schema.sql version 1 and zero timestamps for Git
objects. It supports graph reads and the schema's FTS triggers. It does
not populate prompt vocabulary or SCIP data and does not mark the index
as a completed v10 CI export. A malformed source returns Unsupported.
Search
over combined overlays and native CLI cutover remain separate work.

## Keep links between edits

Large Lean projects are linked in part after an edit. An edit of a file that is not Lean
links all files that are not Lean twice, as they were in the last commit and as they are
now, and changes the graph by the difference (`checkout/others.rs`). Lean files are only
read again if an edited file names them. One that came or went is there without content on
one side, and the Lean part links the rest. Library jars still link everything. In projects of 4,096 files or
more, an edit of scripts, Python, Go, Rust, C, C++, C#, Dart, Swift, VB.NET, PHP, Java, Kotlin or Scala files also keeps the links of all other files if they cannot see
what changed. Java, Kotlin and Scala files are linked in groups of 32, so those of its group are linked again
(`resolve/outside.rs`). In Go, the code of all files decides where a module lives, and all Go files are linked again if that changes. The same holds for Rust and what the names of crates mean. `resolve/script/face.rs` says what they can see: declarations, types
that follow from what a function gives back, `extends`, type references and exports,
with lines by their order. No link depends on the comment above a declaration, except for types that PHP gives in one. `resolve/kept.rs` keeps the links and changes the ids that
moved.

Links are found by names. If a declaration is new, changed or gone, `resolve/kept/changed.rs`
compares the text of both versions and collects its names and those of its members. Files that
mention one of them are linked again, and so are files that mention what these give on, such as
an alias or a field. In PHP, `resolve/php/face.rs` reads this from the parsed file, since
types can come from comments and constructors, and a trait depends on the classes that use it.
It needs the text from before: a process remembers it for up to 64 edited
files, the saved links have it, or Git does. All files are linked if

- names reach more than a tenth of the files,
- a file came or went,
- default exports, new imports or members that code uses without a name, such as operators,
  changed.

A new process starts from the saved links with the fewest different files: those of the last
view or those of the baseline. Derived links and routes always run for all files.

- 3,037 changed files in the last 100 commits of 12 projects, one for each language
  (`examples/history.rs`): other files see nothing of 45%, 7% only add declarations and 48%
  change or remove some. Of 48 such edits of Flutter, 28 have names that at most 0.1% of the
  files mention, and 42 at most 5%.
- A new function in Flutter (`baseline/large_project.py measure --warm`, two edits, each
  answered by a new process): 2.7 s, before 6.2 s, with the same graph.

- Which references count was tried on TypeORM, Mastodon, Vite, Excalidraw and VS Code:
  without `calls`, `instantiates` and `function_ref` in half of the files, the links of
  the other half stayed the same (`examples/face.rs`).
- In the last 1,500 commits of TypeORM, 193 of 425 commits with one to five scripts
  qualify, and 381 of their 737 files.

The rest of this section is the study from before, for a method that would also cover
the other edits. It is on VS Code (21,743 files) and TypeORM (3,620 files).

What an edit changes. 30 single edits in each project, each compared with the
graph before, after renaming ids that only moved:

| Edit | Other files with other links | Other files where only ids moved |
| --- | --- | --- |
| Statement in a body, 20 edits | 0 | 0 to 163 |
| New line at the top, 20 edits | 0, and 1 or 2 where a derived link names a line of the edited file | 0 to 17 |
| Added export, 10 edits | 0 | 0 |
| Renamed export, 10 edits | 1 to 25 in VS Code, 1 to 3 in TypeORM | 0 |

So an edit needs the links of 1 to 26 files, and all 21,743 are linked. Of a later
edit of VS Code (2.4 s) that is 1.2 s for the calls, 0.3 s for links that follow
from others, 0.3 s for routes and 0.2 s to compare. TypeORM takes 0.33 s and
would gain nothing that a user notices.

What a safe method costs. Each file has to keep what it asked, with a hash of the
answer. Linking VS Code once asks 42.5 million questions: 19.0 million names and
ids, 19.4 million files by path, 1.8 million modules, and 2.2 million for derived
links. That is about 2,000 for each file.

- Memory: 16 bytes for each, so at most 0.7 GB, and a fraction of it without
  repeats in one file.
- Time: counting and storing them did not change the time of an edit beyond its
  noise of a few percent. The first index would be slower by as much.
- Risk: this is the cost that counts. About 190 places in 116 files of the
  resolver ask something. Lists of declarations with one name, types that the
  threads share and the 23 passes for derived links read without asking for a
  key. Each needs its own record. One that is forgotten gives a wrong graph, and
  no test of today would show it.

The design, if it is wanted:

1. All lookups of a file go through one recorder. The tables are private to it,
   so that code cannot ask without a record.
2. A file keeps the hashes of its questions and answers: files by content,
   modules by path, names by query. After an edit only questions about changed
   files, paths and names are asked again. A file with the same answers keeps
   its links.
3. Links name their targets by file and position, or a step renames the ids
   that an edit moved. A derived link that names a line needs the same.
4. Derived links and routes read the links of all files. They run as now, which
   leaves about 0.5 s of an edit, until they have records of their own.
5. The random edits run in a mode that links everything too and compares.

The expected gain is about 1.3 s of a 2.4 s edit of VS Code, for 0.1 to 0.7 GB.

Built instead, because they cannot change the graph:

- The baseline is read on up to eight threads. The first edit waited 0.5 to
  0.8 s for it.
- A scan checks the files of the last list while Git makes the new one. If Git
  lists the same bytes, the names of the last scan hold.

Looked at and left, each below 10% of an edit:

- Of the 3.6 GB peak of the first edit about 1.4 GB is the cache file. Each of
  16 threads maps it, and Windows counts its 0.5 GB once for each. The private
  peak is 2.95 GB. Without the map the peak is 2.4 GB, but decoding takes 2.6 s
  instead of 1.25 s.
- Decoding all files at the first edit, 1.25 s. Doing it when the server starts
  would hold 2.3 GB in servers that never see an edit.
- The check for Go files before the derived links, 0.12 s, and the server
  routes, 0.11 s.
- Routes, 0.23 s, and the lists of changed nodes with the write, 0.1 s.

## Verification

From the repository root, run

```powershell
cargo build --release --locked --manifest-path rust/Cargo.toml -p freecg-overlay --features native --examples
python baseline/worktrees.py
cargo test --release --locked --manifest-path rust/Cargo.toml --workspace --all-features
```

The Windows fixture compares baseline and edited graphs to saved
TypeScript indexes. See ../../baseline/README.md for the test sequence.
