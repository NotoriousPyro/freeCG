<p align="center"><img src="plugin/assets/logo.svg" width="112" alt=""></p>
<h1 align="center">freeCG</h1>
<p align="center"><b>A map of your code for coding agents. Local, fast and checked against real compilers.</b></p>
<p align="center">
<a href="https://github.com/NotoriousPyro/freeCG/actions/workflows/freecg.yml"><img src="https://github.com/NotoriousPyro/freeCG/actions/workflows/freecg.yml/badge.svg" alt="Build status"></a>
<a href="https://github.com/NotoriousPyro/freeCG/releases"><img src="https://img.shields.io/github/v/release/NotoriousPyro/freeCG?include_prereleases" alt="Latest release"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-blue" alt="MIT licence"></a>
</p>

freeCG indexes a Git checkout into a graph of functions, types, files and the links between them. Your agent then asks who calls a function, what a change affects or how a feature works, and gets the source back in one answer.

It is one native program. It needs Git, and nothing else: no Node, no database server, no cloud account. Your code stays on your machine.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/report-dark.png">
  <img src="assets/report-light.png" alt="A freeCG report about its own repository: 1,181 files in 40 languages, how each link was found, the most called functions and the languages">
</picture>

<p align="center"><sub><code>freecg report report.html</code>, run on this repository</sub></p>

## Get started

freeCG is in beta. Download [a release](https://github.com/NotoriousPyro/freeCG/releases) for Windows, Linux or macOS, put `freecg` on your PATH, and add it to your agent's MCP settings:

```json
{"mcpServers": {"freecg": {"command": "freecg", "args": ["mcp"]}}}
```

Or install the [plugin](plugin/README.md) for Claude Code, Codex, Gemini CLI or Antigravity. It also works from a shell:

```sh
freecg index                 # build or update the index
freecg search parseConfig    # find a symbol
freecg report report.html    # the page shown above
freecg dashboard             # browse and search in a web browser
```

The [command line guide](rust/cli/README.md) lists every command, tool and setting.

## See it in a browser

`freecg dashboard` prints an address for a page on your own machine. It starts with an overview of your repositories: when each was last updated, its size and its languages. Pick one, then a branch or tag, and search it. A result shows its source, what uses it and what it uses. Names in the source link to their definitions, and each use links to its exact line.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/overview-dark.png">
  <img src="assets/overview-light.png" alt="The overview with six repositories. Each card shows files, symbols, links, languages, branch, commit and when it was updated. Five are up to date and one has new commits">
</picture>

A symbol with its source and what uses it:

<img src="assets/freecg-dashboard.png" alt="The function bootstrap_with in the repository freeCG: its source with linked names, six places that use it and seven things it uses">

- It lists every clone you have used freeCG in.
- Any branch or tag in the clone works. freeCG reads it from Git and leaves your files alone. The first visit indexes it, and later visits reuse that.
- Checkouts on disk include your uncommitted edits, and the page follows them as you save.
- With `--server PORT` it also lists the repositories of your [team server](rust/cli/README.md#dashboard).
- Only this machine can reach the page, and only with the private address.

## Why freeCG

freeCG started from Google's [SpannerCG](https://github.com/cloudspannerecosystem/spannercg). The tables below compare the two.

**The links are right.** freeCG follows imports, scopes and types. We check its links against the compiler or type checker of each language. A tool that matches by name finds many links too, but a large share of them point at the wrong code.

| Language | Judge | freeCG correct | freeCG found | SpannerCG correct | SpannerCG found |
| --- | --- | ---: | ---: | ---: | ---: |
| TypeScript, JavaScript | TypeScript compiler | **99.98%** | **99.9%** | 57.9% | 94.8% |
| Rust | rust-analyzer | **100%** | **99.9%** | 53.8% | 83.5% |
| Go | go/types | **100%** | **99.7%** | 87.5% | 82.3% |
| Python | pyright | **99.99%** | **99.5%** | 77.2% | 71.4% |
| C | clang | **99.98%** | **97.8%** | 93.8% | 74.9% |
| C++ | clang | **99.9%** | **97.9%** | 77.4% | 57.1% |
| Java | javac | **99.99%** | **99.8%** | 70.3% | 72.6% |
| Kotlin | Kotlin compiler | **99.9%** | **96.7%** | 60.6% | 59.9% |
| Scala | Scala compiler | **99.95%** | **95.8%** | 58.2% | 60.4% |
| C# | Roslyn | **99.8%** | **85.0%** | 67.8% | 56.3% |
| Dart | Dart analyzer | **99.96%** | **98.6%** | 71.2% | 87.2% |
| Swift | Swift compiler | **99.9%** | **98.2%** | 65.9% | 61.4% |
| Objective-C | clang | **100%** | **96.1%** | 77.5% | 71.5% |
| PHP | PHPStan | **100%** | **99.8%** | 93.6% | 84.1% |
| Ruby | calls seen while its tests run | **99.98%** | **87.8%** | 83.9% | 58.8% |

We are scoring all tools again with a more lenient rule. The current one expects links at the exact place and of the exact kind that freeCG records, which understates SpannerCG in some languages, Kotlin and Scala above all. "Correct" is the share of links that the judge confirms. "Found" is the share of the judge's links that are present. TypeScript and Rust were measured on this repository, Go and Python on 12 projects each, C# and Java on 9, and the rest on 2 to 6 projects per language. More than half of what C# misses is in one project, Polly, which keeps its imports in build files that freeCG does not read. We fixed mistakes found on many of these projects, so results on other code vary: on public TypeScript projects freeCG found 86% to 97%, and on unseen Rust crates its first runs were 94% to 99% correct. [Raw results](baseline) and [method](rust/extraction/README.md).

**Answers are quick.** The same 108 questions about this repository, on one Windows machine:

| | freeCG | SpannerCG |
| --- | ---: | ---: |
| Median answer | **13.5 ms** | 61.9 ms |
| 95th percentile | **46 ms** | 155 ms |

**It finds the code a question is about.** We asked 51 questions in plain English and by name about five projects that played no part in tuning, and checked which files the answer showed:

| | freeCG | SpannerCG |
| --- | ---: | ---: |
| Needed files shown | **86%** | 60% |
| First file is a needed one | **76%** | 47% |

The questions and the ranking have the same author, so small differences mean little. SpannerCG is better on 6 of all 98 questions. [Questions and results](baseline/explore-eval/README.md).

**Edits show up at once.** Answers include uncommitted changes. You never run a sync command.

**Worktrees share the work.** Ten agents in ten worktrees use one index of the common commit. Each adds only its own edits, which the others never see.

**It sees run-time links.** Events, callbacks, JSX, stores, job queues and web routes have no direct call in the source. freeCG links them for the frameworks it knows and marks them as such.

## How it works

```mermaid
%%{init: {"themeVariables": {"fontSize": "18px"}}}%%
flowchart TB
  subgraph machine[Your machine]
    A[Coding agent] -->|MCP| F[freecg]
    S[Shell] --> F
    W[Browser] -->|dashboard| F
    F --> Q[Query and ranking]
    Q --> O1[Private edits<br/>worktree 1]
    Q --> O2[Private edits<br/>worktree 2]
    O1 --> B[(Shared index of the commit<br/>SQLite)]
    O2 --> B
  end
  B -.->|optional| P[(Team server<br/>PostgreSQL)]
```

1. **Parse.** Tree-sitter grammars turn each file into symbols and references. Results are cached by content, so an unchanged file is parsed once.
2. **Link.** A resolver for each language decides what every reference means. If several targets remain possible, freeCG leaves the reference open instead of guessing.
3. **Store.** The graph of a commit is written once, checked and never changed. Edits go into a small private layer on top.
4. **Answer.** A query reads both layers as one graph. Ranking picks the code that matters and fits it into the agent's context.

| Part | Job |
| --- | --- |
| [`cli`](rust/cli) | Commands, MCP server, ranking, reports |
| [`extraction`](rust/extraction) | Parsing and linking for each language |
| [`worktrees`](rust/worktrees), [`overlay`](rust/overlay) | Shared commits and private edits |
| [`sqlite`](rust/sqlite), [`postgres`](rust/postgres) | Storage |
| [`csr`](rust/csr) | Optional in-memory call graph, still an experiment |
| [`server`](rust/server), [`sync`](rust/sync) | Optional team server and offline copies |

Storage and graph traversal sit behind [one interface](rust/contracts), so a new idea can be swapped in and measured against plain SQLite.

## What it does not do yet

- **Other languages.** 41 languages are indexed. VB.NET still links mostly by name and has not been measured. In Java, Kotlin and Scala, a call whose type comes from a library outside the repository stays unlinked.
- **Very large repositories.** Indexing VS Code (21,743 files) takes about four minutes and 12 GB of memory. That is too much.

[The progress tracker](PROGRESS.md) has the current state, including results that went against us.

## Contributing

Found a wrong or missing link? [Open an issue](https://github.com/NotoriousPyro/freeCG/issues) with a small example. That is the most useful report you can make. See [the contribution guide](CONTRIBUTING.md), and run the tests with:

```sh
cargo test --manifest-path rust/Cargo.toml --locked --workspace --all-features
```

SpannerCG, the TypeScript program freeCG started from, stays in this repository as the reference to compare with. [REFERENCE.md](REFERENCE.md) explains how to run it.

## Origins and licence

freeCG is independently maintained. It derives from Google's [SpannerCG](https://github.com/cloudspannerecosystem/spannercg) and [CodeGraph](https://github.com/colbymchenry/codegraph) by Colby Mchenry. The [MIT licence](LICENSE) keeps their copyright notices.
