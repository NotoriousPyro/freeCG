# Release candidate report

**Status: complete.** The owner approved 1.0 on 22 December 2026, once Lean 4 was included and measured. Speed, memory, CSR, the server under load and the agents were measured on 22 December 2026 on an idle Windows 11 PC with 24 threads, with the build of commit 61da6d7.

## Is it ready?

| Condition for 1.0 | State |
| --- | --- |
| More correct and more found than SpannerCG and CodeGraph in every measured language | Met over all projects of each language |
| Over 90% found and correct in every language | Met over all projects. On held-out projects alone, Ruby (89.8%), C++ (88.2%) and Kotlin (87.5%) miss it |
| A commit does not write a new index | Met: 0.1 to 0.2 MB for a one-file commit in TypeORM, before 242 MB |
| The same on the team server | Met: about 2 MB for a one-file commit in TypeORM, before 482 MB |
| Install, upgrade, rollback, backup and restore work | Met on Windows and Linux, see [drills](../baseline/drills/README.md) |
| Speed, memory and CSR on a quiet machine | Done, see below |
| Agent benchmark against no tool, SpannerCG and CodeGraph | Done, freeCG has the best average in time, cost, tokens and calls |

### Recommendation

Ready for 1.0, with one choice for the owner. The three held-out results below 90% are the only condition that is not met in its strictest reading. In each of the 137 projects on its own, freeCG still finds more links than both other tools, and neither has a higher share of correct ones. The lowest are kramdown (Ruby, 75.7% found), yaml-cpp (82.4%) and snappy (84.0%, both C++). Waiting for these would delay a version that is already ahead.

### Since 1.0

This report is about 1.0. Work for 1.1 on 23 December 2026 changed these points, measured with commit 272e8c6 where nothing else is said:

- **Over 90% found on held-out projects** is now met in the 14 languages that have such projects in the scored set. Lowest are Ruby (92.4%), Scala (92.9%) and Go (94.1%). C++ has 97.9% and Kotlin 99.3%. The TypeScript project there was read during this work, so it is no longer unseen. Two new ones gave 89.5% (Verdaccio) and 94.8% (Vite) at first sight.
- **Lean stays below 90%**: 88.7% over nine projects, 88.3% without the tuned ones. The rest needs Lean's own elaboration. If the project was built with Lake, freeCG now reads what the compiler found. The same files are then source and judge, so there is no accuracy figure for that. With a build that was out of date, none of 16,121 links was missing from a new one.
- **Very large repositories:** the project that did not finish in 1.0 now takes 4 minutes and 14 GB. In projects where thousands of classes share method names, linking no longer takes quadratic time.
- **VS Code** takes 26.8 s to index and 1.0 GB of disk, where 1.0 takes 48.1 s and 1.9 GB on the same quiet PC. An answer after an edit takes 2.4 s, before 2.6 s, and the first one 4.0 s, before 6.1 s. Such an edit needs more memory at its peak: 3.64 GB, before 3.12 GB. The tables of this report still show 1.0.
- **[1.1.0](https://github.com/getfreecg/freeCG/releases/tag/v1.1.0)** was released on that day. With its published archives the local [drills](../baseline/drills/README.md) pass on Windows and Linux: install, upgrade from 1.0.0, rollback, damage, restore and migration. The team server drills were not repeated.
- **[1.2.0](https://github.com/getfreecg/freeCG/releases/tag/v1.2.0)** was released on 24 December 2026. With its published archives the same local drills pass on Windows and Linux, upgraded from 1.1.0. The team server drills were not repeated.
- **[1.2.1](https://github.com/getfreecg/freeCG/releases/tag/v1.2.1)** and **[1.2.2](https://github.com/getfreecg/freeCG/releases/tag/v1.2.2)** followed on the same day with fixes: a crash on variables that stand for each other, partial clones, and terminal windows that flashed up on Windows. The same drills pass on Windows and Linux, upgraded from the version before.
- **[2.0.0](https://github.com/getfreecg/freeCG/releases/tag/v2.0.0)** was released on 24 December 2026. The same drills pass with its published archives on Windows and Linux, upgraded from 1.2.2. On macOS and ARM Linux GitHub installed it and indexed this repository, nothing more was tried there.
- **2.0.1** followed on 25 December 2026 with faster edits in large projects, a faster first index and fixes. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.0.1). The same drills pass with its published archives on Windows and Linux, upgraded from 2.0.0. The damage drill first had to learn the new name of the stored parse results. On macOS and ARM Linux nothing was tried by hand.
- **2.0.2** followed on the same day with faster edits in large projects of most languages and a fix for a crash on C#. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.0.2). The same drills pass with its published archives on Windows and Linux, upgraded from 2.0.1. On macOS and ARM Linux nothing was tried by hand.
- **2.0.3** followed on 26 December 2026. It starts faster in large projects and needs less memory for the first index of Lean. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.0.3). The same drills pass with its published archives on Windows and Linux, upgraded from 2.0.2. On macOS and ARM Linux nothing was tried by hand.
- **2.1.0** followed on the same day. It finds the files of a question more often, also from earlier commits, and says what it knows about named files that are not indexed. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.1.0). The same drills pass with its published archives on Windows and Linux, upgraded from 2.0.3. On macOS and ARM Linux nothing was tried by hand.
- **2.2.0** followed on the same day. Codex uses it without a rule, Mistral Vibe gets answers that it passes on whole, and large projects are updated faster after an edit that only adds code. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.2.0). The same drills pass with its published archives on Windows and Linux, upgraded from 2.1.0. On macOS and ARM Linux nothing was tried by hand.
- **2.3.0** followed on the same day. Large projects are updated faster after an edit that changes or removes code or comments. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.3.0). The same drills pass with its published archives on Windows and Linux, upgraded from 2.2.0. On macOS and ARM Linux nothing was tried by hand.
- **2.4.0** followed on the same day. It reads CUDA and Metal, shows matching code outside of functions, and updates large PHP projects faster. [What changed](https://github.com/getfreecg/freeCG/releases/tag/v2.4.0). The same drills pass with its published archives on Windows and Linux, upgraded from 2.3.0. On macOS and ARM Linux nothing was tried by hand.
- [Speed and memory against 1.0](../PROGRESS.md).

### Acceptance of the open goals

| Goal | Test | Result |
| --- | --- | --- |
| 10 Extraction | No unexplained difference from the reference | Met: 25 comparisons pass, each accepted difference has a reason. This is not an identical graph: compilers show many links of the reference to be wrong, so freeCG leaves those out |
| 11 CLI and MCP | Local indexing and queries on Windows and Linux without Node, SDK or database server | Met, by drills with the release archives |
| 12 Release | Commands, raw data, correctness, throughput, errors, latency, memory, disk | Met by this report. All figures are measurements, none are projections |

## Correctness

- [Accuracy](../baseline/accuracy/README.md) compares links with a compiler or type checker in 137 projects and 16 languages. The page lists every result and the links that could not be judged. CodeGraph is slightly ahead on correct links in PHP when the exact line counts.
- An edit, commit, branch switch or restart gives the same graph as a new index. 3,840 random steps and 49 steps of this repository's history were compared.
- 25 comparisons with the TypeScript reference and the PostgreSQL suite pass. Each accepted difference has a written reason.

### Lean 4, and the build of 1.0

Lean 4 was added after the measurements above. On 22 December 2026 the build with Lean was scored again, on a PC in use:

- All 137 projects give the same counts of confirmed, wrong and found links as before. The change to Lean did not touch other languages.
- On Lean projects that had not been looked at before, 99.2% of the links were correct and 88% were found, from 67% (lean4lean) to 92% (CSLib). That is below the 90% of the other languages. freeCG leaves out names that only Lean's own elaborator can resolve. [All ten measurements](../baseline/accuracy/README.md#lean).
- Neither SpannerCG nor CodeGraph 1.6.7 indexes Lean.
- An index takes as long as in 0.3.0-beta.2. Medians of 7 alternating rounds: TypeORM 3.6 s and 3.9 s in the beta, OkHttp 2.0 s in both, Rich 0.52 s in both, Spectre.Console 1.1 s in both.

| Index of | Lean files | Time, 3 rounds | Index on disk |
| --- | ---: | ---: | ---: |
| Mathlib | 9,428 | 26 to 30 s | 326 MB |
| Lean itself | 2,890 | 8 to 10 s | 113 MB |
| Verso | 799 | 1.3 to 1.9 s | 12 MB |
| Batteries | 297 | 0.7 to 1.0 s | 4 MB |

Mathlib peaked at 2.2 GB of memory on Linux.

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
- [Raw data](../baseline/final) with Hono and the 95th percentiles.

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

Seven questions about seven open-source projects, asked by `claude -p` with Opus 5.6 at low effort, four times for each tool. The questions and projects are those of the CodeGraph README and were not used for tuning. Average change of the medians against an agent that only has search and read tools:

| | freeCG | SpannerCG | CodeGraph | Tectum (2 projects) |
| --- | ---: | ---: | ---: | ---: |
| Time | **-28%** | +6% | -8% | -2% |
| Cost | **-40%** | -14% | -12% | -6% |
| Tokens | **-21%** | +27% | +3% | -8% |
| Tool calls | **-68%** | -21% | -34% | -10% |
| Expected parts named in the answer (87.5% without a tool) | 87.5% | **89.3%** | 86.3% | see below |

Median time and cost of a question:

| | No tool | freeCG | SpannerCG | CodeGraph | Tectum |
| --- | ---: | ---: | ---: | ---: | ---: |
| vscode | 26 s, $0.34 | 20 s, $0.26 | 55 s, $0.32 | 33 s, $0.37 | - |
| excalidraw | 34 s, $0.69 | 26 s, $0.48 | 31 s, $0.68 | 29 s, $0.59 | 32 s, $0.61 |
| django | 29 s, $0.34 | 19 s, $0.21 | 26 s, $0.28 | 23 s, $0.40 | 30 s, $0.34 |
| tokio | 33 s, $0.56 | 22 s, $0.33 | 28 s, $0.40 | 30 s, $0.44 | - |
| okhttp | 22 s, $0.27 | 16 s, $0.08 | 19 s, $0.23 | 20 s, $0.23 | - |
| gin | 16 s, $0.14 | 12 s, $0.09 | 16 s, $0.13 | 12 s, $0.09 | - |
| alamofire | 28 s, $0.44 | 21 s, $0.26 | 23 s, $0.36 | 26 s, $0.35 | - |

- **On the two projects of Tectum,** Excalidraw and Django, freeCG took 30% less time and cost 35% less than no tool. The answers named 85% of the parts with Tectum, 88% with CodeGraph, 90% with freeCG, 92% with SpannerCG and 94% without a tool.
- **The answers are about equally complete, with a tool or without.** Every question has six names that a good answer should mention. On Excalidraw the agent without a tool named 22 of 24 and with freeCG 20. This does not measure wrong statements.
- The questions ask how something works, which an agent can also find by searching. Questions where a missed caller gives a wrong answer, such as what a change breaks, were not tested.
- The average question took $0.40, 27 s, 150,000 tokens and 11.9 calls without a tool, and $0.24, 19 s, 117,000 tokens and 4.1 calls with freeCG. Tokens include text read again from the cache. The runs did not record how they split into input, cached text and output. The script does now.
- SpannerCG costs less than no tool but takes longer, mostly because of VS Code.
- Four runs per question are few, and the cost of a single run varies a lot. Small differences mean little.
- The report of the script flags 5 runs without a tool for a graph tool in a shell command. They only used `grep`, `sed` and the like in a folder with `codegraph` in its path.
- [Raw data](../baseline/final) of all 120 runs. They cost $43.

## Team server

- One server on 2 CPUs and 4 GB answered 8 clients with 2,230 answers per second over a minute, p95 9.4 ms and no errors. During a publication it answered 4 clients with 1,937 per second, p95 5.9 ms. Four requests were rejected at the switch to the new generation, which is intended, and the clients asked again. Server, publisher and PostgreSQL together peaked at 739 MB ([data](../baseline/drills/load.json)).
- An answer that the server has kept takes 0.56 ms instead of 1.04 ms, and four clients get 5,272 of them per second instead of 3,223, for 4 MB more memory ([data](../baseline/final/answers-pg.json.gz), edges of this repository, Windows, 3 rounds, not an idle PC). Access and the visible generation are checked each time, so a kept answer is never out of date. It is on by default and uses at most about 64 MB. Agents rarely repeat a question: in the benchmark above no run sent the same call to freeCG twice. The gain is for several people who ask alike.
- The server of 1.0 answers 8 connections at a time. Up to 32 more wait, for 3 seconds at most. Any beyond that are refused.
- Publishing a one-file commit of TypeORM writes about 2 MB, before 482 MB. 20 generations take 108 MB, before 2.2 GB. Generations that were published before the upgrade stay full copies until they are deleted.
- With source files stored, a commit of one file in TypeORM publishes in 2.6 s, before 11.0 s, and the first publication in 5.8 s, before 13.2 s. Six generations need 20 MB for source files, before 120 MB. Measured with `baseline/drills/commits.py` on Linux, twice each. 0.3.0-beta.1 still has the old behaviour.
- SpannerCG's own server mode needs Google Spanner. No figures for it are published here.

## What still needs TypeScript

Nothing at run time: indexing and queries need one program and Git, no Node, SDK or database server. The [command line guide](../rust/cli/README.md#compared-with-the-typescript-program) lists what only the TypeScript program does.

## Known limits

- Links come from syntax, without a type checker. Names that only exist at run time have no link, and answers say where such calls are.
- 42 languages are indexed and 17 are measured. Most links to VB.NET fields and constants are left out. Resolving VB.NET by type made its index up to twice as slow (staxrip 0.67 s to 1.25 s, DiskImageTool 0.61 s to 1.10 s).
- Memory grows with the source. A repository with over 100,000 files and several gigabytes of source used 42 GB before its index was complete, and the run was stopped ([#37](https://github.com/getfreecg/freeCG/issues/37)).
- The team server of 1.0 has no TLS. Later versions have it. It has no user accounts beyond a token file.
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
