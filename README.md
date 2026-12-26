<p align="center"><img src="plugin/assets/logo.svg" width="112" alt=""></p>
<h1 align="center">freeCG</h1>
<p align="center"><b>A map of your code for coding agents. Local, fast and checked against real compilers.</b></p>
<p align="center">
<a href="https://github.com/getfreecg/freeCG/actions/workflows/freecg.yml"><img src="https://github.com/getfreecg/freeCG/actions/workflows/freecg.yml/badge.svg" alt="Build status"></a>
<a href="https://github.com/getfreecg/freeCG/releases"><img src="https://img.shields.io/github/v/release/getfreecg/freeCG?include_prereleases" alt="Latest release"></a>
<a href="LICENSE"><img src="https://img.shields.io/badge/licence-MIT-blue" alt="MIT licence"></a>
</p>
<p align="center"><a href="https://getfreecg.github.io/"><b>Website and documentation</b></a></p>

freeCG indexes a Git checkout into a graph of functions, types, files and the links between them. Your agent then asks who calls a function, what a change affects or how a feature works, and gets the source back in one answer.

It is one native program. It needs Git, and nothing else: no Node, no database server, no cloud account. Your code stays on your machine.

<img src="assets/overview.png" alt="The overview with six repositories. Each card shows files, symbols, links, languages, branch, commit, when it was updated, and how many calls lead outside or are unknown. Five are up to date and one has new commits">

<p align="center"><sub>The overview in <code>freecg dashboard</code></sub></p>

## Get started

Download [the latest release](https://github.com/getfreecg/freeCG/releases/latest) for Windows, Linux or macOS, put `freecg` on your PATH, and add it to your agent's MCP settings:

```json
{"mcpServers": {"freecg": {"command": "freecg", "args": ["mcp"]}}}
```

Or install the [plugin](plugin/README.md) for Claude Code, Codex, Gemini CLI or Antigravity. [Connect your agent](docs/agents.md) has the settings for others and a prompt that lets the agent set itself up. freeCG also works from a shell:

```sh
freecg index                 # build or update the index
freecg search parseConfig    # find a symbol
freecg report report.html    # one page about this checkout, to keep or send
freecg dashboard             # the page shown above
```

The [command line guide](rust/cli/README.md) lists every command, tool and setting.
[Install, upgrade and roll back](docs/upgrading.md) also explains the cache.
[Run a team server](docs/team-server.md) covers deployment, backup and rollback.

## See it in a browser

`freecg dashboard` prints an address for a page on your own machine. It starts with an overview of your repositories: when each was last updated, its size and its languages. Pick one, then a branch or tag, and search it. A result shows its source, what uses it and what it uses. Names in the source link to their definitions, and each use links to its exact line.

<img src="assets/freecg-dashboard.png" alt="The function bootstrap_with in the repository freeCG: its source with linked names, eight places that use it and nine things it uses">

- It lists every clone you have used freeCG in.
- Any branch or tag in the clone works. freeCG reads it from Git and leaves your files alone. The first visit indexes it, and later visits reuse that.
- Checkouts on disk include your uncommitted edits, and the page follows them as you save.
- With `--server HOST:PORT` it also lists the repositories of your [team server](rust/cli/README.md#dashboard).
- Only this machine can reach the page, and only with the private address.

## Why freeCG

freeCG started from Google's [SpannerCG](https://github.com/cloudspannerecosystem/spannercg), which itself grew out of [CodeGraph](https://github.com/colbymchenry/codegraph). The tables below compare them.

**The links are right.** freeCG follows imports, scopes and types. We checked the links of all three tools against the compiler or type checker of each language, on 207 projects and with the same rule for each:

| Language (projects) | Judge | freeCG correct | SpannerCG correct | CodeGraph correct | freeCG found | SpannerCG found | CodeGraph found |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| TS/JS (4) | TypeScript compiler | **99.9%** | 71.4% | 97.5% | **98.0%** | 65.6% | 72.7% |
| Rust (38) | rust-analyzer | **99.6%** | 65.7% | 95.0% | **95.1%** | 41.6% | 70.1% |
| Go (12) | go/types | **100%** | 88.4% | 99.5% | **97.5%** | 62.8% | 78.7% |
| Python (12) | pyright | **99.9%** | 80.6% | 98.7% | **99.3%** | 54.9% | 74.5% |
| C (4) | clang | **99.9%** | 97.6% | 98.3% | **95.4%** | 57.8% | 60.4% |
| C++ (6) | clang | **99.9%** | 84.2% | 96.1% | **98.1%** | 38.9% | 49.9% |
| Java (9) | javac | **99.9%** | 72.9% | 96.4% | **98.6%** | 49.3% | 67.5% |
| Kotlin (5) | Kotlin compiler | **99.9%** | 63.0% | 88.9% | **97.0%** | 51.2% | 64.8% |
| Scala (5) | Scala compiler | **99.7%** | 62.0% | 83.4% | **96.0%** | 34.0% | 41.3% |
| C# (9) | Roslyn | **99.8%** | 72.0% | 92.9% | **97.8%** | 40.3% | 63.4% |
| VB.NET (9) | Roslyn | **99.9%** | 53.7% | 98.8% | **99.0%** | 39.2% | 61.4% |
| Dart (6) | Dart analyzer | **99.9%** | 73.7% | 94.7% | **98.3%** | 56.9% | 80.7% |
| Swift (6) | Swift compiler | **99.7%** | 74.2% | 90.5% | **95.0%** | 53.9% | 61.7% |
| Objective-C (2) | clang | **99.7%** | 86.5% | 94.6% | **96.3%** | 61.6% | 63.2% |
| PHP (5) | PHPStan | **99.9%** | 94.9% | 99.2% | **99.5%** | 79.6% | 85.8% |
| Ruby (5) | calls seen while its tests run | **99.9%** | 85.3% | 96.6% | **96.2%** | 26.3% | 25.1% |
| Lua (4) | lua-language-server | **99.8%** | 86.8% | 98.4% | **95.9%** | 69.0% | 69.0% |
| Luau (5) | luau-lsp | **99.6%** | 64.8% | 69.1% | **99.1%** | 28.9% | 28.9% |
| Elixir (5) | Elixir compiler | **99.9%** | not indexed | not indexed | **98.8%** | not indexed | not indexed |
| Haskell (5) | GHC | **99.6%** | not indexed | not indexed | **98.6%** | not indexed | not indexed |
| PowerShell (5) | parser and `Get-Command` of PowerShell | **99.9%** | not indexed | not indexed | **99.4%** | not indexed | not indexed |
| Bash (5) | calls seen while its tests run | **99.5%** | not indexed | not indexed | **97.5%** | not indexed | not indexed |
| Perl (8) | what Perl binds while the tests run | **99.7%** | not indexed | not indexed | **91.3%** | not indexed | not indexed |
| Jupyter notebooks (5) | pyright on the cells | **99.9%** | not indexed | not indexed | **99.5%** | not indexed | not indexed |
| HTML and CSS (6) | parsers of pages, sheets and scripts | **99.96%** | not indexed | not indexed | **99.2%** | not indexed | not indexed |
| Emacs Lisp (5) | Emacs | **99.8%** | not indexed | not indexed | **89.2%** | not indexed | not indexed |
| Maven builds (5) | Maven | **99.7%** | not indexed | not indexed | **96.3%** | not indexed | not indexed |
| Gradle builds (3) | Gradle | **100%** | not indexed | not indexed | **99.1%** | not indexed | not indexed |
| Lean 4 (9) | Lean compiler | **99.3%** | not indexed | not indexed | **88.7%** | not indexed | not indexed |

Also compared: [CodeGraphContext](baseline/codegraphcontext/README.md), by the same rule, and [Egent Code Plexus](baseline/ecp/README.md), by an easier one because its links have no line.

"Correct" is the share of a tool's links that the judge confirms. "Found" is the share of the judge's links between a project's functions, types and files that the tool has. freeCG leads on both in every language, and finds at least 90% in each except Lean and Emacs Lisp. For the projects that we never tuned for it holds too, with one exception: Catalyst in Perl has 58%. The next is Ruby with 92%.

Some code picks what to call only while it runs, for example by a name from a file. No index can link that, so freeCG adds a short note to the answer instead of staying silent.

Lua and Luau are judged by language servers, because neither has a compiler that names declarations. Four of the nine projects were not used to improve the resolver, except that one of them showed a crash. They gave [99.6% correct and 96.9% found for Lua, 99.0% and 98.3% for Luau](baseline/accuracy/README.md#lua-and-luau).

Only freeCG indexes Elixir. Two of its five projects were used to build it. The other three gave [99.96% correct and 98.5% found](baseline/accuracy/README.md#elixir) with the first build.

Only freeCG indexes Haskell. Two of its five projects were used to build it. The other three gave [99.2% correct and 98.6% found](baseline/accuracy/README.md#haskell) with the first build.

Only freeCG indexes shell scripts. For Bash the judge sees only the lines that the tests ran, so many links have no answer. One project per language was scored once and never used for a fix. They gave [100% correct and found for PowerShell, 100% and 99.8% for Bash](baseline/accuracy/README.md#powershell-and-bash).

Only freeCG indexes Perl. Seven of its eight projects were used to build it. The eighth, Catalyst, was scored once before a last fix. It gave [98.9% correct and only 58% found](baseline/accuracy/README.md#perl), because the framework hands its context `$c` to the code without a class. Expect the same in other programs on such a framework. Subs that a program makes while it runs, such as the keywords of Dancer2, are not indexed and not counted.

Only freeCG indexes Jupyter notebooks, HTML and CSS. A page links to the files that it loads and to the classes, ids and functions in them. If several style sheets of the page declare a class, it links to [each of them](baseline/accuracy/README.md#notebooks-and-pages). Generated pages and minified files stay out.

Only freeCG indexes Emacs Lisp. Two of its five projects were scored once and never used for a fix. They gave [99.7% correct and 97.4% found](baseline/accuracy/README.md#emacs-lisp). The total is below 90% because of one file of a macro library, whose examples are arguments of a macro that does not say if they are code. freeCG leaves those out.

Only freeCG links the modules of Maven and Gradle builds, so an agent can ask what depends on a module. It also has tasks, version catalogs and properties. Three projects were scored once and never used for a fix: [100% correct in all of them, 100% found in ZooKeeper, 96.8% in quarkus-http and 97.5% in detekt](baseline/accuracy/README.md#builds-of-maven-and-gradle). A property that a Maven profile declares again can stay without a link. Dependencies that a loop over modules adds are not found and not counted.

Only freeCG indexes Lean 4. How much it finds depends on the project, [from 68% to 98%](baseline/accuracy/README.md#lean): it leaves out names that only Lean itself can work out while it checks a proof. If you have built the project with Lake, freeCG takes those from the files that the compiler left, for every file that has not changed since. The table is without a build. All of Mathlib (9,428 files) is indexed in about 30 seconds.

SQL files are indexed as well: tables, views, functions, triggers and the links between them, for PostgreSQL, SQLite, MySQL, SQL Server, Spanner and BigQuery. Judged by PostgreSQL and SQLite on four projects that we had not looked at before, 98.54% of the links were correct and 92.23% were found by the first build. The judge was corrected after that. [Results](baseline/accuracy/README.md#sql). SQL in strings of other languages is not linked.

We fixed mistakes in freeCG on many of these projects, so other code can score lower. In TypeScript and C++ about 40% of freeCG's links are in code that the compiler did not build, and they are not scored. [Rule, limits and every project](baseline/accuracy/README.md).

**Agents spend less for the same answer.** Claude answered seven "how does this work" questions about seven open-source projects, four times with each tool, at low effort. High effort was not tested. The average question:

| | Search and read only | With freeCG | Change |
| --- | ---: | ---: | ---: |
| Cost | $0.40 | **$0.24** | **-40%** |
| Time | 27 s | **19 s** | **-28%** |
| Tokens | 150,000 | **117,000** | **-21%** |
| Tool calls | 11.9 | **4.1** | **-68%** |
| Expected parts named in the answer | 87.5% | 87.5% | same |

- **Why it is cheaper:** one call to freeCG returns the code that matters, where the agent would otherwise search and open file after file.
- **Tokens** are all text that the model reads and writes over the whole question, including text it reads again from its cache. Cost falls more than tokens because the kinds have different prices: output is the most expensive and cached text the cheapest.
- **Expected parts** are six names per question that a good answer should mention. This shows whether an answer is complete, not whether every statement in it is right.
- Changes are averaged per project, so they can differ slightly from the amounts. Your numbers will vary with the model, the code and the question.

The same test with each tool. Tectum knows the language of two of the projects:

| Change against no tool | freeCG | SpannerCG | CodeGraph | Tectum (2 projects) |
| --- | ---: | ---: | ---: | ---: |
| Time | **-28%** | +6% | -8% | -2% |
| Cost | **-40%** | -14% | -12% | -6% |
| Tokens | **-21%** | +27% | +3% | -8% |
| Tool calls | **-68%** | -21% | -34% | -10% |

Over all seven projects the answers named 86% to 89% of the expected parts, with and without a tool. [Every project and the limits](docs/release-candidate.md#agent-benchmark).

**It is fast, also on large code.** Medians of five rounds on an idle Windows PC:

| | freeCG | SpannerCG | CodeGraph |
| --- | ---: | ---: | ---: |
| Index VS Code (21,743 files) | **46 s** | 143 s | 262 s |
| Memory to index VS Code | **3.0 GB** | 10.2 GB | 12.7 GB |
| Answer a question about VS Code | **14 ms** | 8,524 ms | 452 ms |
| See an edit in VS Code | **2.5 s** | 10.7 s | 44.7 s |
| Index TypeORM (3,620 files) | **2.6 s** | 5.9 s | 7.6 s |
| Answer a question about TypeORM | **9 ms** | 172 ms | 24 ms |
| See an edit in TypeORM | **0.25 s** | 0.63 s | 0.93 s |

freeCG 1.0 was measured here. Other tools win in places: `impact` on TypeORM takes 9 ms in freeCG and 2 to 3 ms in the others. [All figures](docs/release-candidate.md#speed-and-size).

freeCG 1.1 is faster again. VS Code on the same PC, medians of three rounds:

| | freeCG 1.0 | freeCG 1.1 |
| --- | ---: | ---: |
| Index | 48 s | **27 s** |
| Disk space of the index | 1.9 GB | **1.0 GB** |
| First answer after an edit | 6.1 s | **4.0 s** |
| Later answers after an edit | 2.6 s | **2.4 s** |
| Peak memory while editing | **3.1 GB** | 3.6 GB |

It also indexes a repository with over 100,000 files, on which 1.0 ran out of memory, in about 4 minutes. [Measurements](PROGRESS.md).

**It finds the code a question is about.** We asked 51 questions in plain English and by name about five projects that played no part in tuning, and checked which files the answer showed:

| | freeCG | SpannerCG |
| --- | ---: | ---: |
| Needed files shown | **86%** | 60% |
| First file is a needed one | **76%** | 47% |

The questions and the ranking have the same author, so small differences mean little. SpannerCG is better on 6 of all 98 questions. [Questions and results](baseline/explore-eval/README.md).

**Answers are never out of date.** freeCG looks for changes before every answer, so an edit is in the next one, committed or not. You never run a sync command. A team server checks with every request that you ask about the current publication, also when it gives an answer again that it has kept.

**A team can share one index.** The optional [team server](docs/team-server.md) is one program and one folder. PostgreSQL is an option for a long history, or to move the work to a database that you run anyway. Answers per second on one PC in use, for this repository:

| Clients at once | Files (default) | PostgreSQL (option) |
| --- | ---: | ---: |
| 1 | **528** | 222 |
| 4 | **1,440** | 721 |
| 8 | **2,253** | 1,342 |

Both gave the same 403 answers. Files need more disk: 20 more versions of this repository take 417 MB, in PostgreSQL 0.1 MB, so the server keeps the newest ten. Up to version 1.1 the team server needs PostgreSQL.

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
  B -.->|optional| P[(Team server<br/>SQLite or PostgreSQL)]
```

1. **Parse.** Tree-sitter grammars turn each file into symbols and references. Results are cached by content, so an unchanged file is parsed once.
2. **Link.** A resolver for each language decides what every reference means. If several targets remain possible, freeCG leaves the reference open instead of guessing.
3. **Store.** The graph of a commit is written once, checked and never changed. Edits go into a small private layer on top.
4. **Answer.** A query reads both layers as one graph. Ranking picks the code that matters and fits it into the agent's context.

| Part | Job |
| --- | --- |
| [`cli`](rust/cli) | Commands, MCP server, [language server for editors](rust/cli/README.md#use-it-from-an-editor), ranking, reports |
| [`extraction`](rust/extraction) | Parsing and linking for each language |
| [`worktrees`](rust/worktrees), [`overlay`](rust/overlay) | Shared commits and private edits |
| [`sqlite`](rust/sqlite), [`postgres`](rust/postgres) | Storage |
| [`csr`](rust/csr) | Optional in-memory call graph, off by default |
| [`server`](rust/server), [`sync`](rust/sync) | Optional team server and offline copies |

Storage and graph traversal sit behind [one interface](rust/contracts), so a new idea can be swapped in and measured against plain SQLite.

## Where the index is stored

In SQLite files in a folder of your user account, never in your project:

| System | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\freecg` |
| macOS | `~/Library/Caches/freecg` |
| Linux and WSL | `$XDG_CACHE_HOME/freecg`, or `~/.cache/freecg` if that is not set |

The environment variable `FREECG_CACHE` or the option `--cache DIR` chooses another existing folder outside of the checkout. Use the same one for your agent and for commands you type, or each builds its own index. The folder holds names, signatures and comments from your code, and in large projects the text of files that you edited, so keep it private. You can delete it when no `freecg` process runs, and freeCG builds the index again. Only copies from a team server have to be fetched again. [The cache](docs/upgrading.md#the-cache) says what each file is.

## What it does not do yet

- **Other languages.** 53 languages are indexed. HCL files of Terragrunt, Packer and Nomad are read like Terraform, but no compiler has checked their links. For VB.NET, constants are linked in their own file only, as in C#, and most links to fields are left out. In Java, Kotlin and Scala, a call whose type comes from a library outside the repository gets a link only if a build has [downloaded the jar](rust/extraction/README.md#library-jars) on this machine.
- **Very large repositories.** Memory grows with the source: Mathlib needs 2.2 GB and VS Code 2.0 GB. From 1.1 on, a repository with over 100,000 files and several gigabytes of source needs about 14 GB, where 1.0 ran out of memory at 42 GB. An edit of a Lean file there takes 1 to 2 seconds. After an edit of another file in a large Lean project, freeCG links all files that are not Lean again. In other projects it links everything again. The first index can take minutes. Leave out large folders of data or generated code with [`exclude`](rust/cli/README.md#project-settings) before you start it. VS Code (21,743 files) takes 27 s and 2.0 GB of memory to index, and 1 GB of disk. An answer after an edit takes 2.4 s and up to 3.6 GB there, and 4 s for the first edit after a start. In a repository of 3,600 files it takes 0.3 s.

[The progress tracker](PROGRESS.md) has the current state, including results that went against us.

## Contributing

Found a wrong or missing link? [Open an issue](https://github.com/getfreecg/freeCG/issues) with a small example. That is the most useful report you can make. See [the contribution guide](CONTRIBUTING.md), and run the tests with:

```sh
cargo test --manifest-path rust/Cargo.toml --locked --workspace --all-features
```

## Origins and licence

freeCG is independently maintained. It derives from Google's [SpannerCG](https://github.com/cloudspannerecosystem/spannercg) and [CodeGraph](https://github.com/colbymchenry/codegraph) by Colby Mchenry. The [MIT licence](LICENSE) keeps their copyright notices.
