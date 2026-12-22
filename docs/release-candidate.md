# Release candidate report

**Status: draft.** Figures marked *pending* need a quiet machine and the release candidate build. Everything else was measured on a busy Windows 11 PC with 24 threads, unless it says otherwise.

## Is it ready?

| Condition for 1.0 | State |
| --- | --- |
| More correct and more found than SpannerCG and CodeGraph in every measured language | Met over all projects of each language |
| Over 90% found and correct in every language | Met over all projects. On held-out projects alone, Ruby (89.8%), C++ (88.2%) and Kotlin (87.5%) miss it |
| A commit does not write a new index | Met: 0.1 to 0.2 MB for a one-file commit in TypeORM, before 242 MB |
| The same on the team server | Met: about 2 MB for a one-file commit in TypeORM, before 482 MB |
| Install, upgrade, rollback, backup and restore work | Met on Windows and Linux, see [drills](../baseline/drills/README.md) |
| Speed, memory and CSR on a quiet machine | *Pending* |
| Agent benchmark against no tool, SpannerCG and CodeGraph | *Pending* |

## Correctness

- [Accuracy](../baseline/accuracy/README.md) compares links with a compiler or type checker in 128 projects and 15 languages. The page lists every result and the links that could not be judged. CodeGraph is slightly ahead on correct links in PHP when the exact line counts.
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

Correct covers all links that a tool has, so for Tectum it is about calls alone. Between 0.4% and 8% of its TypeScript calls lead to inner functions that could not be matched, depending on the project. In Hono, Tectum finds as many calls as freeCG (72.8% and 72.7%). Tectum's map of VS Code failed, also with 24 GB of memory. Speed is *pending*. [Scripts](../baseline/tectum).

## Speed and size

Trial numbers: medians of three runs on TypeORM, single runs on VS Code.

| | TypeORM (3,620 files) | VS Code (21,743 files) |
| --- | --- | --- |
| Index | 2.9 s | 53 s |
| Peak memory of an index | 229 MB | 3.0 GB |
| Index on disk, with the cache of parsed files | 101 MB | 2.0 GB |
| First answer after an edit | 0.28 s | 2.8 s, the first one in a process 6.4 s |

Against SpannerCG and CodeGraph: *pending*. In a trial, `impact` was slower in freeCG than in both, about 11 ms against 2 to 3 ms on TypeORM. It follows more links there.

## CSR

*Pending.* Answers were identical in all modes in the trials. On a small repository the times hardly differ. On a graph with 1.2 million links the slowest answers were faster, for about 400 MB more memory. The default stays SQLite until the replay in [DECISIONS.md](../baseline/DECISIONS.md) has run.

## Agent benchmark

*Pending.*

## Team server

- One server on 2 CPUs and 4 GB answered 4 clients during a publication with 905 answers per second, p95 20 ms. Four requests were rejected at the switch to the new generation, which is intended, and the clients asked again. The whole group peaked at 662 MB. This is a [trial](../baseline/drills/load.json), the quiet run is *pending*.
- The server answers 8 connections at a time. Up to 32 more wait, for 3 seconds at most. Any beyond that are refused.
- Publishing a one-file commit of TypeORM writes about 2 MB, before 482 MB. 20 generations take 108 MB, before 2.2 GB. Generations that were published before the upgrade stay full copies until they are deleted.
- SpannerCG's own server mode needs Google Spanner. No figures for it are published here.

## What still needs TypeScript

Nothing at run time: indexing and queries need one program and Git, no Node, SDK or database server. The [command line guide](../rust/cli/README.md#compared-with-the-typescript-program) lists what only the TypeScript program does. It stays in `src/` as the reference.

## Known limits

- Links come from syntax, without a type checker. Names that only exist at run time have no link, and answers say where such calls are.
- 41 languages are indexed and 15 are measured. VB.NET links mostly by name.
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
