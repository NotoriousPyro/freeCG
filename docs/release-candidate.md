# Release candidate report

**Status: draft.** Figures marked *pending* are still being measured. Speed, memory, CSR and the server under load were measured on 22 December 2026 on an idle Windows 11 PC with 24 threads, with the build of commit 61da6d7.

## Is it ready?

| Condition for 1.0 | State |
| --- | --- |
| More correct and more found than SpannerCG and CodeGraph in every measured language | Met over all projects of each language |
| Over 90% found and correct in every language | Met over all projects. On held-out projects alone, Ruby (89.8%), C++ (88.2%) and Kotlin (87.5%) miss it |
| A commit does not write a new index | Met: 0.1 to 0.2 MB for a one-file commit in TypeORM, before 242 MB |
| The same on the team server | Met: about 2 MB for a one-file commit in TypeORM, before 482 MB |
| Install, upgrade, rollback, backup and restore work | Met on Windows and Linux, see [drills](../baseline/drills/README.md) |
| Speed, memory and CSR on a quiet machine | Done, see below |
| Agent benchmark against no tool, SpannerCG and CodeGraph | *Pending* |

## Correctness

- [Accuracy](../baseline/accuracy/README.md) compares links with a compiler or type checker in 137 projects and 16 languages. The page lists every result and the links that could not be judged. CodeGraph is slightly ahead on correct links in PHP when the exact line counts.
- An edit, commit, branch switch or restart gives the same graph as a new index. 3,840 random steps and 49 steps of this repository's history were compared.
- 25 comparisons with the TypeScript reference and the PostgreSQL suite pass. Each accepted difference has a written reason.

### Against Tectum

[Tectum](https://github.com/078sky/tectum) 0.1.0 maps TypeScript, JavaScript and Python for agents and checks design rules, which freeCG does not. Its map has calls and no other links. Scored in 16 of the projects above, for calls in the files that Tectum scans:

| | freeCG | Tectum | CodeGraph | SpannerCG |
| --- | ---: | ---: | ---: | ---: |
| Python, correct | 99.9% | 99.9% | 98.5% | 81.2% |
| Python, calls found | 98.3% | 42.3% | 76.5% | 70.0% |
| TypeScript, correct | 100.0% | 100.0% | 98.2% | 79.3% |
| TypeScript, calls found | 83.0% | 68.9% | 72.2% | 65.9% |

Correct covers all links that a tool has, so for Tectum it is about calls alone. Between 0.4% and 8% of its TypeScript calls lead to inner functions that could not be matched, depending on the project. In Hono, Tectum finds as many calls as freeCG (72.8% and 72.7%). Tectum's map of VS Code failed, also with 24 GB of memory. [Scripts](../baseline/tectum).

## Speed and size

Medians of 5 rounds with a new index each, and the tool order rotated. All tools answer the same 30 names through their own MCP server.

| | freeCG | SpannerCG | CodeGraph |
| --- | ---: | ---: | ---: |
| **VS Code (21,743 files)** | | | |
| Index | **46 s** | 143 s | 262 s |
| Peak memory of an index | **3.0 GB** | 10.2 GB | 12.7 GB |
| Index on disk | **2.0 GB** | 2.3 GB | 2.7 GB |
| First answer that has an edit | **2.5 s** | 10.7 s | 44.7 s |
| Answers before that without the edit | **0** | 75 | 1,461 |
| Peak memory while serving | 3.0 GB | 4.4 GB | **2.7 GB** |
| `explore` | **14 ms** | 8,524 ms | 452 ms |
| `callers` | **1.1 ms** | 98 ms | 1.5 ms |
| `impact` | **1.2 ms** | 98 ms | 1.9 ms |
| **TypeORM (3,620 files)** | | | |
| Index | **2.6 s** | 5.9 s | 7.6 s |
| Peak memory of an index | **260 MB** | 1,669 MB | 1,253 MB |
| Index on disk | **101 MB** | 127 MB | 124 MB |
| First answer that has an edit | **0.25 s** | 0.63 s | 0.93 s |
| Answers before that without the edit | **0** | 274 | 291 |
| Peak memory while serving | **259 MB** | 467 MB | 461 MB |
| `explore` | **8.9 ms** | 172 ms | 24 ms |
| `callers` | 1.2 ms | 2.7 ms | **1.2 ms** |
| `impact` | 9.3 ms | 3.1 ms | **2.4 ms** |

- **Where others win:** `impact` on TypeORM is slower in freeCG, which follows more links there. On VS Code, CodeGraph uses less memory while it serves. `callees` is about 0.3 ms faster in CodeGraph on TypeORM. On Hono all small lookups take about 1 ms in every tool.
- The first edit after a start is slower. On VS Code freeCG took 5.9 s for it. SpannerCG (1.4 s) and CodeGraph (1.5 s) were faster there, and much slower for every edit after it.
- freeCG waits for its index, so no answer is out of date. The others answer at once from the old index, and the table counts those answers.
- SpannerCG and CodeGraph ran without their background service, so that every round started fresh.
- Tectum on TypeORM: 12.2 s for its first map, 1.6 GB, 37 MB on disk, 1.1 s for a question and 12.4 s for one after an edit. It starts a new process for each command.
- [Raw data](../baseline/release) with Hono and the 95th percentiles.

## CSR

**Decision: CSR stays optional. Direct SQLite reads remain the default.** On a team server with a lot of traffic, CSR is worth turning on.

Each mode got the same calls in 5 fresh sessions per scenario, without errors. The table is for an existing snapshot without edits:

| Graph | Links | p50 direct / CSR | p95 direct / CSR | Peak memory direct / CSR |
| --- | ---: | ---: | ---: | ---: |
| This repository | 62,249 | 1.2 / 1.1 ms | 5.5 / 4.4 ms | 295 / 318 MB |
| Synthetic | 1,234,154 | 7.9 / 7.7 ms | 192 / 102 ms | 815 / 1,174 MB |
| VS Code | 2,807,622 | 2.0 / 1.9 ms | 124 / 96 ms | 2,818 / 3,762 MB |

- **Without a snapshot CSR is slower.** A session on VS Code took 25.1 s instead of 15.7 s while the snapshot was built beside the calls.
- **With two edited worktrees** of VS Code, CSR peaked at 4.8 GB against 2.9 GB.
- **PostgreSQL:** with a finished snapshot, p50 fell from 1.05 to 0.73 ms, and four clients got 4,470 answers per second instead of 3,129. That took 25 MB more memory and 1.2 s at the start, on the graph of this repository.

## Agent benchmark

*Pending.*

## Team server

- One server on 2 CPUs and 4 GB answered 8 clients with 2,230 answers per second over a minute, p95 9.4 ms and no errors. During a publication it answered 4 clients with 1,937 per second, p95 5.9 ms. Four requests were rejected at the switch to the new generation, which is intended, and the clients asked again. Server, publisher and PostgreSQL together peaked at 739 MB ([data](../baseline/drills/load.json)).
- The server answers 8 connections at a time. Up to 32 more wait, for 3 seconds at most. Any beyond that are refused.
- Publishing a one-file commit of TypeORM writes about 2 MB, before 482 MB. 20 generations take 108 MB, before 2.2 GB. Generations that were published before the upgrade stay full copies until they are deleted.
- SpannerCG's own server mode needs Google Spanner. No figures for it are published here.

## What still needs TypeScript

Nothing at run time: indexing and queries need one program and Git, no Node, SDK or database server. The [command line guide](../rust/cli/README.md#compared-with-the-typescript-program) lists what only the TypeScript program does. It stays in `src/` as the reference.

## Known limits

- Links come from syntax, without a type checker. Names that only exist at run time have no link, and answers say where such calls are.
- 41 languages are indexed and 16 are measured. Most links to VB.NET fields and constants are left out. Resolving VB.NET by type made its index up to twice as slow (staxrip 0.67 s to 1.25 s, DiskImageTool 0.61 s to 1.10 s).
- The team server has no TLS and no user accounts beyond a token file.
- After a return to 0.2.0-beta.1, offline graphs need one `freecg refresh`.
- No macOS drill has run outside CI.

## Decisions

- SQLite stays the local store. LMDB read faster but had slower commits, without a gain end to end ([decision](../baseline/DECISIONS.md)).
- A store of our own is not needed: naming symbols by number made the SQLite index 4 to 5 times smaller.

## Repeat it

```sh
python baseline/accuracy/score.py              # see baseline/accuracy/README.md
python baseline/speed.py TOOLS.json WORK REPO...
python baseline/traversal_bench.py freecg REPO WORK
node rust/postgres/traversal.cjs REPO OUT.json
python baseline/agent-bench/run.py ask TOOLS.json WORK --out FILE
python baseline/drills/local.py --help         # and team.py, load.py
```
