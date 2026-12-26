# One accuracy rule for three code graphs

`score.py` compares the graphs of freeCG, SpannerCG and CodeGraph 1.6.7 with what a compiler (for Ruby, a traced test run) says. All three get the same rule. [summary.json](summary.json) has the counts, commits, versions, index times and database sizes.

The other audits in `baseline/*-audit` ask about the uses that freeCG's extractor reported. This one asks about every use the compiler reports, so "found" is lower here for every tool.

## Results

Each cell is correct / found in percent, and freeCG is bold. The links of all projects of a language are added up, so large projects count more. TS/JS is TypeScript and JavaScript.

| Language (projects) | Judge | freeCG | SpannerCG | CodeGraph |
| --- | --- | ---: | ---: | ---: |
| [TS/JS](#the-rule) (4) | TypeScript compiler | **99.95** / **98.0** | 71.44 / 65.6 | 97.45 / 72.7 |
| [Rust](#the-rule) (38) | rust-analyzer | **99.57** / **95.1** | 65.68 / 41.6 | 95.02 / 70.1 |
| [Go](#the-rule) (12) | go/types | **100.00** / **97.5** | 88.44 / 62.8 | 99.48 / 78.7 |
| [Python](#the-rule) (12) | pyright | **99.97** / **99.3** | 80.59 / 54.9 | 98.74 / 74.5 |
| [C](#the-rule) (4) | clang | **99.95** / **95.4** | 97.56 / 57.8 | 98.33 / 60.4 |
| [C++](#the-rule) (6) | clang | **99.88** / **98.1** | 84.19 / 38.9 | 96.12 / 49.9 |
| [Java](#the-rule) (9) | javac | **99.95** / **98.6** | 72.87 / 49.3 | 96.44 / 67.5 |
| [Kotlin](#the-rule) (5) | Kotlin compiler | **99.96** / **97.0** | 62.98 / 51.2 | 88.90 / 64.8 |
| [Scala](#the-rule) (5) | Scala compiler | **99.67** / **96.0** | 62.04 / 34.0 | 83.40 / 41.3 |
| [C#](#the-rule) (9) | Roslyn | **99.76** / **97.8** | 72.00 / 40.3 | 92.86 / 63.4 |
| [VB.NET](#the-rule) (9) | Roslyn | **99.98** / **99.0** | 53.74 / 39.2 | 98.75 / 61.4 |
| [Dart](#the-rule) (6) | Dart analyzer | **99.88** / **98.3** | 73.73 / 56.9 | 94.69 / 80.7 |
| [Swift](#the-rule) (6) | Swift compiler | **99.70** / **95.0** | 74.18 / 53.9 | 90.52 / 61.7 |
| [Objective-C](#the-rule) (2) | clang | **99.68** / **96.3** | 86.50 / 61.6 | 94.62 / 63.2 |
| [PHP](#the-rule) (5) | PHPStan | **99.90** / **99.5** | 94.94 / 79.6 | 99.17 / 85.8 |
| [Ruby](#the-rule) (5) | calls seen while its tests run | **99.92** / **96.2** | 85.32 / 26.3 | 96.59 / 25.1 |
| [Lua](#lua-and-luau) (4) | lua-language-server | **99.76** / **95.9** | 86.83 / 69.0 | 98.42 / 69.0 |
| [Luau](#lua-and-luau) (5) | luau-lsp | **99.61** / **99.1** | 64.84 / 28.9 | 69.10 / 28.9 |
| [Elixir](#elixir) (5) | Elixir compiler | **99.94** / **98.8** | not indexed | not indexed |
| [Haskell](#haskell) (5) | GHC | **99.65** / **98.6** | not indexed | not indexed |
| [PowerShell](#powershell-and-bash) (5) | parser and `Get-Command` of PowerShell | **99.99** / **99.4** | not indexed | not indexed |
| [Bash](#powershell-and-bash) (5) | calls seen while its tests run | **99.46** / **97.5** | not indexed | not indexed |
| [Perl](#perl) (8) | what Perl binds while the tests run | **99.73** / **91.3** | not indexed | not indexed |
| [Jupyter notebooks](#notebooks-and-pages) (5) | pyright on the cells | **99.98** / **99.5** | not indexed | not indexed |
| [HTML and CSS](#notebooks-and-pages) (6) | parsers of pages, sheets and scripts | **99.96** / **99.2** | not indexed | not indexed |
| [Emacs Lisp](#emacs-lisp) (5) | Emacs | **99.84** / **89.2** | not indexed | not indexed |
| [Maven builds](#builds-of-maven-and-gradle) (5) | Maven | **99.66** / **96.3** | not indexed | not indexed |
| [Gradle builds](#builds-of-maven-and-gradle) (3) | Gradle | **100.00** / **99.1** | not indexed | not indexed |
| [Lean 4](#lean) (9) | Lean compiler | **99.34** / **88.7** | not indexed | not indexed |

- **Which version:** the first 16 rows are freeCG 1.1 (commit 272e8c6). The others are from the builds that their sections name. They have not all been measured again with a later version.
- **Where a figure comes from:** `python baseline/accuracy/table.py` makes this table from the counts in the files beside this page. The build of the website stops if this table or the one in the main README says something else.
- **Not in the table:** [SQL](#sql) is counted by another rule. [Callbacks of TypeScript](#typescript-callbacks) and [library jars](#library-jars-for-java-kotlin-and-scala) are measured on their own.

**The median project.** Half of the projects do better and half do worse. This and the tables below are for the first 16 languages:

| Language (projects) | freeCG | SpannerCG | CodeGraph |
| --- | ---: | ---: | ---: |
| TS/JS (4) | **99.97** / **97.7** | 76.28 / 64.7 | 97.90 / 74.0 |
| Rust (38) | **100.00** / **93.2** | 70.20 / 39.6 | 96.04 / 64.7 |
| Go (12) | **100.00** / **99.9** | 92.04 / 62.2 | 99.78 / 80.5 |
| Python (12) | **99.99** / **99.6** | 83.33 / 57.5 | 99.48 / 75.5 |
| C (4) | **99.94** / **98.5** | 98.60 / 59.8 | 98.85 / 61.9 |
| C++ (6) | **99.97** / **98.0** | 80.48 / 43.5 | 94.73 / 53.2 |
| Java (9) | **100.00** / **99.3** | 72.39 / 54.5 | 97.82 / 67.2 |
| Kotlin (5) | **99.96** / **98.8** | 66.26 / 55.5 | 93.08 / 73.1 |
| Scala (5) | **99.57** / **97.2** | 61.86 / 34.7 | 85.48 / 43.2 |
| C# (9) | **99.99** / **98.1** | 72.81 / 50.8 | 90.07 / 62.4 |
| VB.NET (9) | **100.00** / **99.3** | 77.63 / 41.0 | 99.05 / 60.8 |
| Dart (6) | **99.95** / **98.0** | 71.48 / 67.5 | 96.44 / 81.5 |
| Swift (6) | **99.80** / **97.8** | 81.77 / 55.7 | 89.83 / 60.2 |
| Objective-C (2) | **99.70** / **96.1** | 85.78 / 57.8 | 93.57 / 59.5 |
| PHP (5) | **99.96** / **99.7** | 93.79 / 84.5 | 99.13 / 85.1 |
| Ruby (5) | **99.97** / **96.3** | 78.35 / 35.5 | 97.14 / 46.5 |

## The rule

A link is a source file, the line of the use and the declaration it leads to (file, name, line). Its kind, column and written name are ignored. `contains` edges are left out.

- **found**: of the compiler's links into the project, the share the graph has. It counts links to functions, types and files. Links to fields, constants and enum members are in `found_with_data` of `score.py`. The kind of a declaration is decided once for all tools.
- **correct**: of the graph's links that can be judged, the share the compiler confirms. A link to a project declaration is wrong if the compiler binds the name to something outside the project.
- **unjudged**: the file was not compiled, the compiler has nothing on that line, or it does not say what the name on that line means. These links are counted, and are in neither figure.

Which node is the declaration:

- The innermost node of that name around the compiler's line, or one that starts up to 3 lines below it. Tools start a node at its annotations, its keyword or its value.
- A type and its constructors stand for each other. So do a C struct and its typedef, the parts of an Objective-C class, and a Swift type and its extensions in the project.
- Names of PHP and VB.NET match in any letter case.

Which line is the use:

- Any line from the start of the expression to the name counts. An import counts on every line of its statement, an `extends` link also at the head of its declaration.
- A link without a line is judged over the lines of the declaration it comes from.

Left out for every tool:

- edges with `provenance` `heuristic` or with `synthesizedBy`, and edges of `route` nodes
- edges to an import statement's own node
- parameters, local variables and modules in front of a name
- members a compiler generates, inferred `var` types, names from inside a macro, and names in comments

A pytest fixture linked from a parameter of its name is unjudged, because the type checker cannot see that pytest connects them.

## How much the choices matter

Only the line of the name itself accepted, correct / found:

| Language | freeCG | SpannerCG | CodeGraph |
| --- | ---: | ---: | ---: |
| TS/JS | **99.16** / **97.3** | 71.05 / 65.2 | 96.74 / 72.1 |
| Rust | **98.31** / **93.8** | 64.37 / 40.7 | 93.76 / 69.1 |
| Go | **98.95** / **97.5** | 87.89 / 62.3 | 98.20 / 77.5 |
| Python | **99.92** / **99.3** | 80.54 / 54.9 | 98.73 / 74.5 |
| C | **99.95** / **95.4** | 97.56 / 57.8 | 95.41 / 60.5 |
| C++ | **99.84** / **98.0** | 84.13 / 38.9 | 96.07 / 49.9 |
| Java | **98.77** / **97.5** | 72.65 / 49.1 | 96.00 / 67.2 |
| Kotlin | **83.60** / **83.3** | 58.20 / 48.9 | 80.04 / 60.5 |
| Scala | **98.14** / **94.3** | 61.98 / 33.9 | 82.26 / 40.6 |
| C# | **96.50** / **94.4** | 71.97 / 40.3 | 92.81 / 63.4 |
| VB.NET | **99.97** / **99.0** | 53.73 / 39.2 | 98.75 / 61.4 |
| Dart | **99.88** / **98.3** | 73.73 / 56.9 | 94.69 / 80.7 |
| Swift | **98.37** / **94.1** | 73.07 / 53.0 | 89.33 / 60.8 |
| Objective-C | **99.42** / **96.3** | 86.13 / 61.3 | 94.24 / 63.0 |
| PHP | 98.06 / **96.5** | 94.33 / 78.5 | **98.53** / 84.6 |
| Ruby | **99.40** / **95.7** | 85.31 / 26.3 | 96.55 / 25.1 |

Another overload, the same method in a super- or subtype, or the companion of a type also accepted, correct only:

| Language | freeCG | SpannerCG | CodeGraph |
| --- | ---: | ---: | ---: |
| TS/JS | **99.96** | 72.46 | 98.59 |
| Rust | **99.69** | 71.37 | 96.26 |
| Go | **100.00** | 90.43 | 99.69 |
| Python | **99.99** | 83.67 | 99.15 |
| C | **99.97** | 98.13 | 98.98 |
| C++ | **99.89** | 93.81 | 99.22 |
| Java | **99.96** | 85.13 | 98.94 |
| Kotlin | **99.97** | 69.56 | 93.90 |
| Scala | **99.68** | 78.23 | 87.67 |
| C# | **99.78** | 81.05 | 97.93 |
| VB.NET | **99.99** | 58.68 | 99.71 |
| Dart | **99.88** | 75.43 | 95.01 |
| Swift | **99.75** | 79.85 | 95.15 |
| Objective-C | **99.68** | 89.05 | 94.84 |
| PHP | **99.90** | 96.57 | 99.66 |
| Ruby | **99.92** | 86.97 | 96.76 |

Unjudged links, and their share of the graph's links:

| Language | freeCG | SpannerCG | CodeGraph |
| --- | --- | --- | --- |
| TS/JS | 60354 (39%) | 60828 (41%) | 53917 (42%) |
| Rust | 16004 (16%) | 14016 (18%) | 14275 (16%) |
| Go | 1427 (3%) | 1004 (2%) | 1135 (2%) |
| Python | 259 (0%) | 5857 (12%) | 4137 (8%) |
| C | 3878 (17%) | 2191 (16%) | 2415 (16%) |
| C++ | 33898 (39%) | 26126 (52%) | 23948 (46%) |
| Java | 11886 (4%) | 8323 (4%) | 8527 (4%) |
| Kotlin | 18489 (19%) | 10825 (14%) | 8715 (13%) |
| Scala | 4726 (30%) | 960 (13%) | 1859 (24%) |
| C# | 7933 (6%) | 4609 (5%) | 5875 (5%) |
| VB.NET | 617 (1%) | 562 (1%) | 650 (1%) |
| Dart | 3827 (8%) | 3439 (8%) | 10309 (18%) |
| Swift | 4038 (14%) | 4362 (19%) | 2850 (14%) |
| Objective-C | 590 (22%) | 633 (25%) | 553 (23%) |
| PHP | 546 (2%) | 1826 (6%) | 1778 (6%) |
| Ruby | 2234 (11%) | 1311 (19%) | 1168 (20%) |

## Check by hand

One person's reading, by an AI agent, of the source behind sampled judgements (`sample.py`):

1. First round, 15 wrong and 15 missed links per tool and language where there were that many. 90 of 614 "wrong" judgements (14.7%) and 19 of 675 "missed" (2.8%) were unfair. Each cause was corrected in the rule for all tools.
2. New sample after those corrections, 6 wrong and 4 missed. 5 of 248 "wrong" (2.0%) and 1 of 180 "missed" (0.6%) were unfair. All 5 were against freeCG. Four of the six causes were then corrected too; two remain, `require` of a file that assigns `module.exports`, and calls of Scala's `apply` that are not written.

About 45 of the 248 are open to debate and stay wrong: code for another platform or build option, a name defined twice in an `if`, an overriding method, a Scala companion. 135 links counted as confirmed (one project per language, three per tool) were read too, by source line and target: none looked wrong.

Both rounds were on the build of commit 39fe8245, before freeCG recorded uses outside calls. The links added since then have not been read by hand.

## Limits

- Code that the compiler did not build is unjudged. That is most of the unjudged TypeScript (tests of typeorm) and C++.
- Compiler rows have gaps: Kotlin type names in signatures, Java fields after a dot, Swift initialisers and subscripts. These links are missing from "found" for every tool.
- Ruby covers only lines that its tests ran. Its links are what happened in that run.
- The Rust crates are the newest versions on crates.io, because the ones of the earlier audit were not recorded.
- Files above 1 MB are not indexed by SpannerCG, above 2 MB not by freeCG: one in picocli and one in http (Dart) are between. They count as missed for SpannerCG.
- Index times are from one run on a busy machine.
- VB.NET was added later. Six projects were used to improve freeCG, three were not looked at before. Their first result was 100.00 / 99.8 (WinNUT-Client), 99.79 / 97.7 (Owl) and 99.91 / 99.0 (DiskImageTool), see [summary.json](../dotnet-audit/summary.json) of the .NET audit. freeCG leaves out most links to VB.NET values: with them it finds 9% to 62% per project, CodeGraph 49% to 89%. Nobody has read a sample by hand.
- Since v70, a VB.NET constant is linked to the declarations of its own file that use it, as in C#. `python baseline/accuracy/constants.py vbnet REPO rows.jsonl freecg.sqlite` compares these links with Roslyn. On the 9 projects 1,230 are correct, none is wrong, and 99.4% are found. DiskImageTool was scored once, at the end: 859 correct, none wrong, 99.3% found. Uses in other files are left out on purpose, 1,283 of them. The other links did not change.

## Lua and Luau

[lua.json](lua.json) has the counts. Each cell is correct / found, and "before" is freeCG 1.1 without the parser and resolver for Lua.

| Project | Kind | Commit | Role | Links judged | Before | freeCG | SpannerCG | CodeGraph |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| lazy.nvim | plugin manager for Neovim | 306a055 | tuned | 1,970 | 99.59 / 30.8 | **100.00** / **99.2** | 90.87 / 47.5 | 95.18 / 45.6 |
| KOReader | e-book reader | 92295af | fixed after its first score | 23,727 | 99.66 / 51.4 | **99.81** / **95.1** | 86.00 / 72.2 | 98.70 / 71.9 |
| APISIX | API gateway | ad292f2 | held out | 7,930 | 99.64 / 52.9 | **99.77** / **97.5** | 89.15 / 64.2 | 97.86 / 66.3 |
| lite-xl | text editor | df8fffd | held out | 2,964 | 96.71 / 15.5 | **99.11** / **95.3** | 86.36 / 71.3 | 99.03 / 68.4 |
| **Lua together** | | | | 36,591 | 99.58 / 48.0 | **99.76** / **95.9** | 86.83 / 69.0 | 98.42 / 69.0 |
| Fusion | UI library for Roblox | 2790f7b | tuned | 1,954 | **100.00** / 5.8 | 99.90 / **99.9** | 47.96 / 31.4 | 45.70 / 30.7 |
| Rojo | its Roblox plugin | 8c3278c | fixed after its first score | 1,393 | 97.54 / 21.8 | **99.93** / **97.3** | 88.58 / 57.7 | 89.92 / 58.1 |
| Lute | Luau runtime and tools | b1d3dca | fixed after its first score | 14,959 | no links | **99.97** / **99.8** | 66.26 / 29.1 | 67.52 / 28.6 |
| react-lua | React in Luau | df4b407 | held out | 10,252 | no links | **99.03** / **98.2** | 62.85 / 22.9 | 76.28 / 23.6 |
| Matter | entity component library | f31981b | held out | 935 | **100.00** / 5.8 | 99.36 / **99.2** | 88.46 / 45.4 | 89.44 / 45.4 |
| **Luau together** | | | | 29,493 | 98.42 / 1.6 | **99.61** / **99.1** | 64.84 / 28.9 | 69.10 / 28.9 |

**The judges** are lua-language-server 3.19.4 for Lua and luau-lsp 1.71.0 for Luau, which uses the type checker of Luau. [ask.py](lua/ask.py) asks the server for the definition of every name and of every string in a `require`. For Roblox projects the server gets the tree that Rojo 7.8.1 makes.

**What was held out.** Each language began with one project to tune on and two held out. The first score of the held-out ones missed the goal: KOReader had 62% found and Rojo 65%. Three causes were fixed:

- One file that wraps the global `require` turned off `require` in the whole project.
- `FindFirstAncestor` did not know the name of the Rojo project.
- The type `setmetatable<T, M>` was not read.

So KOReader, Rojo and Lute no longer count as held out. APISIX showed no cause that was fixed. lite-xl, react-lua and Matter were added after that. On lite-xl the program crashed at first. The crash is fixed, and the resolver was not changed in any other way.

**The judge was corrected after the first scores**, by the same rule for all tools:

- If a field or variable only gives another name to a value, as in `parse = parser.parse`, the answer of the server for that value counts. luau-lsp stops at the name.
- If the server does not know the value, a link from that name is unjudged.
- A place that luau-lsp gives in the wrong file is left out.

Results:

- **Wrong:** a field that a test replaces with its own function, a function that is wrapped under the same name in the same file, and methods where the type and the class both declare the name.
- **Missed:** mostly functions of a table that several files fill, such as the devices of KOReader, and fields that the program fills by a computed name.
- **Unjudged:** 30% of freeCG's links in KOReader. The server does not know the type of globals such as `G_reader_settings` and of some `self` fields. Neither figure has these links.
- Files with a line of more than 5,000 characters are generated data and are not judged. Submodules and packages that are not in the repository were not fetched. Files of Luau with `declare` are not parsed.
- 30 random links from the seven projects that were not tuned on were read by hand beside the source, also unjudged ones. All were right.

```sh
rojo sourcemap PROJECT.project.json --include-non-scripts -o sourcemap.json   # Roblox projects
python baseline/accuracy/lua/ask.py --settings luals.json REPO asked.jsonl lua-language-server
python baseline/accuracy/lua/ask.py --open --settings luau.json REPO asked.jsonl luau-lsp lsp
python baseline/accuracy/neutral.py lua REPO rows.jsonl asked.jsonl
python baseline/accuracy/score.py lua REPO rows.jsonl freecg=baseline.sqlite spannercg=spannercg.db codegraph=codegraph.db --out lua-NAME.json
```

`luau.json` is `{"luau-lsp": {"platform": {"type": "roblox"}, "sourcemap": {"enabled": true, "autogenerate": false}, "require": {"mode": "relativeToFile"}}}`. For Lute the platform is `standard`, without a sourcemap. `luals.json` is `{"Lua":{"runtime":{"version":"LuaJIT","path":["?.lua","?/init.lua","lua/?.lua","lua/?/init.lua"]},"workspace":{"checkThirdParty":false,"maxPreload":20000,"preloadFileSize":10000,"useGitIgnore":false},"diagnostics":{"enable":false},"telemetry":{"enable":false},"completion":{"enable":false},"semantic":{"enable":false}}}`.

## Elixir

Only freeCG indexes Elixir. The file table of SpannerCG has no `.ex`, and CodeGraph 1.6.7 left out every Elixir file of Plug. The five projects together give 99.94% correct and 98.8% found. [elixir.json](elixir.json) has the counts.

The judge is the Elixir compiler, 1.20.5. A [compilation tracer](elixir/trace.exs) writes each call, macro, alias, import and struct that it resolves, with line and column. Types come from the debug information of the compiled modules. The project and its tests are compiled in the official Docker image, but no test is run.

| Project | Kind | Commit | Role | Links judged | Correct / found |
| --- | --- | --- | --- | ---: | ---: |
| Plug | web library | 41d2f0f | tuned | 4,761 | **99.50** / **98.7** |
| Livebook | Phoenix application | 551d97d | tuned | 15,676 | **100.00** / **99.9** |
| Ecto | database library with many macros | da0ad4b | held out | 14,340 | **99.92** / **96.8** |
| Credo | command line tool | e08ab67 | held out | 9,496 | **100.00** / **95.8** |
| Hexpm | Phoenix application | 288b29d | held out | 36,507 | **99.97** / **99.9** |

The held-out projects were scored once, with the build of commit 255593c. Nothing was changed after that. Together they give 99.96 / 98.5.

- **Wrong:** 48 links. In 27 a module that the project declares gets `call`, `render` or another function that is written there, but a macro makes the version that runs. In 5 a test fixture has the name of a library's module. The other 16 are modules, mostly ones that a test declares inside a function. The compiler does not see those before the test runs, so these links are right for a reader.
- **Missed:** mostly functions that a module writes in a loop, with `unquote` in their head, and calls that reach a macro through quoted code that freeCG does not follow, such as `field` in a schema of Ecto's own tests.
- A name counts only if it is written at the place that the compiler gives. What a macro makes is in neither figure. Code in `quote` is unjudged, and so are `mix.exs` and the files in `config`, which the tracer does not see.
- A module in front of a function, `A` in `A.f()`, does not count as missed if the function is judged. If no source declares the function, the module counts. `%A{}` can lead to the module or to its `defstruct`.
- Links from a function to the callback that it implements are judged, but do not count for "found".
- 30 random links of Credo were read by hand beside the source. All were right.

```sh
docker run --rm --cpus 6 -v REPO:/src:ro -v $PWD/baseline/accuracy/elixir:/judge:ro -v OUT:/out elixir@sha256:236299437b11381a951b01fb245507e3cd183e387b06096184aef3ded823b854 sh /judge/judge.sh NAME
python baseline/accuracy/neutral.py elixir REPO rows.jsonl OUT/NAME.jsonl
python baseline/accuracy/score.py elixir REPO rows.jsonl freecg=baseline.sqlite --out elixir-NAME.json
```

`judge.sh` needs line ends of Unix. It downloads the packages that the project depends on.

## Haskell

Only freeCG indexes Haskell. Neither SpannerCG nor CodeGraph 1.6.7 has `.hs` in its file table. The five projects together give 99.65% correct and 98.6% found. [haskell.json](haskell.json) has the counts.

The judge is GHC 9.8.4. With `-fwrite-ide-info` it writes `.hie` files with the declaration of every name. [Dump.hs](haskell/Dump.hs) reads them with the library of GHC. The projects and their tests are compiled in the official Docker image, but no test is run.

| Project | Kind | Commit | Role | Links judged | Correct / found |
| --- | --- | --- | --- | ---: | ---: |
| ShellCheck | command line tool | d414421 | tuned | 11,969 | **100.00** / **100.0** |
| aeson | JSON library, 6 packages with CPP and Template Haskell | f8e9b7a | tuned | 10,621 | **99.99** / **97.2** |
| megaparsec | parser library with many classes | a4d2b5d | held out | 7,143 | **98.47** / **97.2** |
| xmonad | window manager | 4bf9500 | held out | 2,004 | **99.92** / **100.0** |
| Shake | build system | 526051c | held out | 8,573 | **99.54** / **99.4** |

The held-out projects were scored once, with the build of commit 625ccd9. The extractor was not changed after that. Together they give 99.18 / 98.6. megaparsec alone is below 99% correct.

- **Wrong:** 171 links. 106 lead to the type `ParsecT` of megaparsec and are right for a reader. Its node starts at the kind signature one line above, so the rule takes the constructor of the same name for the declaration. 46 are in one file of Shake, where the grammar does not read a local `infix` line and the operator below it. The other 19 are mostly fields of records that are updated in a scope that has the same names.
- **Missed:** 550 links. 282 lead to `KeyMap` of aeson, which has two versions behind `#if` and `#else`. Which one is compiled depends on a flag, so there is no link. 195 are in one test of megaparsec that the grammar cannot read. 30 are in a test of Shake that stands after `#else`.
- A name counts only if it is written at the place that GHC gives. What `deriving` or Template Haskell makes is in neither figure. A name bound by `C{..}` counts as a use of the field.
- Constructors and fields are not in "found", as in the other languages. With them the five projects have 100.0, 97.4, 96.1, 100.0 and 99.5.
- Signatures, `infix` lines, pragmas, further equations of a function, and names in quotes of Template Haskell are unjudged. So is code that this GHC and platform do not compile.
- A type and a constructor of the same name on one line stand for each other, as the rule says.
- 30 random links of the held-out projects were read by hand beside the source. All were right.

```sh
docker run --rm --cpus 2 --memory 8g -v REPOS:/src:ro -v $PWD/baseline/accuracy/haskell:/judge:ro -v OUT:/out haskell@sha256:2221ee2d1e2e7c91a9a4cee9a62bc06db89e6a7a70d126419a67e4590811c1b1 sh /judge/judge.sh NAME...
python baseline/accuracy/neutral.py haskell REPOS/NAME rows.jsonl OUT/NAME.tsv
python baseline/accuracy/score.py haskell REPOS/NAME rows.jsonl freecg=baseline.sqlite --out haskell-NAME.json
```

`judge.sh` needs line ends of Unix. It downloads the packages that the projects depend on. xmonad also needs `apt-get install libx11-dev libxrandr-dev libxinerama-dev libxss-dev` before it.

## PowerShell and Bash

Only freeCG indexes shell scripts. The file tables of SpannerCG and CodeGraph 1.6.7 have no `.ps1`, `.sh` or `.bash`. [shells.json](shells.json) has the counts.

"Judged" is the share of freeCG's links for which the judge has an answer. The rest is in neither figure.

| Project | Kind | Commit | Role | Links judged | Judged | First score | Now |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| Scoop | command line installer | fdd8f6a | tuned | 2,259 | 99% | - | **100.00** / **100.0** |
| PoshBot | chat bot with classes | 0eb5d33 | tuned | 1,845 | 96% | - | **100.00** / **100.0** |
| Pester | test framework | 3c2bdb5 | fixed after its first score | 11,355 | 71% | 99.65 / 96.6 | **99.96** / **98.0** |
| dbatools | SQL Server administration | 8069dac | fixed after its first score | 20,912 | 94% | 100.00 / 96.8 | **100.00** / **99.9** |
| PowerShellForGitHub | client of a web API | fd4fa65 | held out | 2,571 | 92% | 100.00 / 100.0 | **100.00** / **100.0** |
| **PowerShell together** | | | | 38,942 | 86% | | **99.99** / **99.4** |
| bats-core | test framework | 76427d9 | tuned | 1,534 | 85% | - | **99.67** / **97.0** |
| asdf | version manager | 31e8c93 | tuned | 524 | 72% | - | **100.00** / **99.4** |
| Bash-it | shell framework | 362e802 | fixed after its first score | 358 | 15% | 96.23 / 92.7 | **95.47** / **94.1** |
| nvm | version manager in POSIX sh | f31a166 | fixed after its first score | 2,590 | 22% | 99.72 / 95.3 | **99.68** / **97.5** |
| rbenv | version manager | 305403b | held out | 482 | 92% | 100.00 / 99.8 | **100.00** / **99.8** |
| **Bash together** | | | | 5,488 | 32% | | **99.46** / **97.5** |

**The judge of PowerShell** is PowerShell itself, in [judge.ps1](powershell/judge.ps1). Its parser finds the names. The functions of the module are loaded, and `Get-Command` says what each command name means there. The type inference of PowerShell gives the type of a receiver. It has no answer for a command of a module that is not installed.

**The judge of Bash** is a trace of the project's own tests, in [trace.sh](bash/trace.sh). Bash writes each command that it runs, with its file, line and function. So only code that the tests ran is judged. In Bash-it that is 15% of the links and in nvm 22%, because one run takes one branch and one theme. The tests ran in a container without network: 358 of 360 pass for asdf, 513 of 517 for bats-core, 359 of 363 for Bash-it, 461 of 498 for nvm and 178 of 179 for rbenv.

**What was held out.** Pester, dbatools, Bash-it and nvm were scored once. Then random links were read by hand, and that found a mistake which the judge had not seen. Of the links in dbatools, 3,786 led to a stand-in for `Write-Message` inside one test. The real one is a compiled command that is not in the container, so the judge had no answer, and the first 100.00 is too good. Three causes were fixed:

- A function that a script block, a Bats file or another function declares now serves no other file.
- What a name means in a test now depends on its line. Before, the first line of a test file with that name counted for all.
- `\. file`, as nvm writes it, loads the file.

So these four no longer count as held out. PowerShellForGitHub and rbenv were added after that, scored once, and what is read and linked was not changed after that. Files without an extension are read whatever their first letter is. That came from the list of files of nvm, before its first score.

- **Wrong:** 5 links for PowerShell, all in Pester, which tests how it replaces commands. For Bash 29. In 16, all in Bash-it, a test replaces a function of the project with its own, so the link is right for a reader. In 6 a function named `printf` is declared further down than its call.
- **Missed:** in Pester, methods on objects whose type is not written. In Bash, functions that a test replaces, a file whose name is only known at run time, and functions passed by name.
- A source whose file name does not stand on the line, as in `source "$FILE"`, is not judged.
- **The scorer was changed** before the held-out projects were scored: it counts names with a hyphen as one name, and files without an extension belong to Bash.
- 30 random links per language were read by hand beside the source with the last build, also unjudged ones. All were right.

The scripts run code of the project, so use them only in a container. Line ends must be those of Unix.

```sh
docker run --rm --network none -v REPO:/src:ro -v $PWD/baseline/accuracy/powershell:/judge:ro -v OUT:/out mcr.microsoft.com/powershell@sha256:042240d57ec9e47e511033b92625a8d95875ee5860af3015992c248b58a8be81 pwsh -NoProfile -File /judge/judge.ps1 /src /out/NAME.jsonl 'src/*.ps1'
docker run --rm --network none -v REPO:/src:ro -v BATS:/bats:ro -v $PWD/baseline/accuracy/bash:/judge:ro -v OUT:/out IMAGE bash -c 'cd /src; bash /judge/judge.sh NAME "/bats/bin/bats --tap" test/*.bats'
python baseline/accuracy/bash/calls.py REPO OUT/NAME.trace OUT/NAME.jsonl
python baseline/accuracy/neutral.py bash REPO rows.jsonl OUT/NAME.jsonl
python baseline/accuracy/score.py bash REPO rows.jsonl freecg=baseline.sqlite --out bash-NAME.json
```

The last arguments of `judge.ps1` are the files that the module loads. IMAGE is made with [Dockerfile](bash/Dockerfile). BATS is bats-core at the commit above. nvm has scripts instead of Bats tests, and [urchin.sh](bash/urchin.sh) runs one of them. Bash-it needs `MAIN_BASH_IT_DIR=/work/bash-it` and `MAIN_BASH_IT_GITDIR=/work/bash-it/.git`.

## Perl

Only freeCG indexes Perl. The file tables of SpannerCG and CodeGraph 1.6.7 have no `.pl`, `.pm` or `.t`. [perl.json](perl.json) has the counts.

"Judged" is the share of freeCG's links for which the judge has an answer. "Made at run time" counts links of the judge to a sub that the program makes while it runs. It has no declaration, so it is in neither figure.

| Project | Kind | Commit | Role | Links judged | Judged | Made at run time | Correct / found |
| --- | --- | --- | --- | ---: | ---: | ---: | ---: |
| Mojolicious | web framework | 9d6593e | tuned | 27,590 | 95% | 2,318 | **99.69** / **90.6** |
| Dancer2 | web framework with Moo | 95cb321 | tuned | 2,810 | 95% | 1,640 | **99.67** / **91.6** |
| ExifTool | metadata of images | a990b69 | tuned | 12,409 | 68% | 2 | **99.98** / **99.3** |
| ack | search tool | 369f607 | tuned | 1,646 | 98% | 0 | **100.00** / **97.6** |
| Perl::Critic | code checker | 8ce2cc3 | tuned | 3,619 | 92% | 0 | **100.00** / **94.6** |
| Plack | web servers and middleware | 9599edb | tuned | 1,708 | 90% | 164 | **99.22** / **97.1** |
| Dist::Zilla | release tool with Moose | ca73e61 | tuned | 1,398 | 79% | 113 | **99.74** / **91.2** |
| Catalyst | web framework with Moose | 1d40b8e | held out | 3,425 | 88% | 958 | **98.91** / **58.3** |
| **Perl together** | | | | 54,605 | 86% | 5,195 | **99.73** / **91.3** |

**The judge is Perl itself**, with a small module in C, [Judge.xs](perl/Judge.xs). While Perl compiles a file, the module notes which sub each name is bound to. While the tests run, it notes which sub each method call reaches. `rows.py` only looks up the column in the source. Only code that compiled counts, and a method call only if a test ran it. In ExifTool that is 68% of the links, because the tests write few formats. All tests passed in the container without network: 3,884 for Mojolicious, 1,738 for Dancer2, 618 for ExifTool, 885 for ack, 6,837 for Perl::Critic and 502 for Dist::Zilla. Of the 1,475 tests of Plack 8 failed there, in six files, and of the 3,784 of Catalyst 10, in two.

- **Held out:** Catalyst was scored once, and the table has that score. **It misses both goals, with 98.91% correct and 58.3% found.**
  - Two thirds of the 1,429 missed links are methods of the context, `$c`. The framework hands it to each action, and the code never says its class. Most subs call one or two methods with common names on it, such as `$c->res->body`. That is too little evidence for the rule below.
  - `use Catalyst` makes the package a child of Catalyst while it runs. So `MyApp->setup` and `MyApp->config` are missed.
  - 18 of the 27 wrong links have one cause: `local *setup = sub { }` in a block of `Catalyst.pm` replaces the method for a moment, and freeCG took it for the declaration. This was fixed after the score. Catalyst now has 99.59% and 59.0%, Dancer2 99.70%, and the other six differ by at most 0.06 points.
- **Held out before:** each of these was scored once, and then used to improve freeCG. The first scores were:

  | | Correct | Found | What was missing |
  | --- | ---: | ---: | --- |
  | ack | 100 | 98.5 | |
  | Perl::Critic | 98.85 | 90.4 | export lists with `Readonly`, evidence for a class |
  | Plack | 99.22 | 97.1 | |
  | Dist::Zilla | 100 | 29.0 | 166 of 223 files in folders named `Dist` or `dist`, groups of `Sub::Exporter` |

- **Values of an unknown class:** the methods called on a value link to the only class that has them all. This now needs evidence: at least two methods, one of them with a telling name, or a file that loads no library from outside. The rule costs found links in every project: 1.8 points in Mojolicious, 1.6 in Dancer2, 0.5 in ExifTool, 1.0 in ack and 2.7 in Perl::Critic. It removed all 38 wrong links of Perl::Critic.
- **Wrong in Plack:** 13 links, most of them methods such as `uri` and `headers` of an `HTTP::Request` from a library. `Plack::Request` has all of them too, so the evidence was not enough.
- **Wrong in the others:** in Mojolicious 44 of 94 are the functions of `Mojo::JSON`, which it replaces if a faster module is installed, as in the container. In Dancer2 most are methods that a plugin gets while it runs.
- **Missed in the others:** methods on values from a callback or a list, whose class is not written, mostly with a common name such as `render` or `on`.
- A method that a class overrides counts as right if the link leads to the method above it, as for Ruby. Accessors count at the line of their `has`.
- 72 random links of the build before were read by hand beside the source, 30 of them from ack and Perl::Critic, also unjudged ones. 70 were right. The other two are in Dancer2, where the program replaces the method while it runs. 60 more from Plack, Dist::Zilla and Catalyst were all right.

The tests run code of the project, so use them only in a container. IMAGE is made with [Dockerfile](perl/Dockerfile) and the modules that the project needs.

```sh
docker build --build-arg MODULES="Moo Plack ..." -t IMAGE baseline/accuracy/perl
docker run --rm --network none -v REPO:/src:ro -v $PWD/baseline/accuracy/perl:/judge:ro -v OUT:/out IMAGE bash /judge/judge.sh NAME -r t
python baseline/accuracy/perl/rows.py REPO OUT/NAME.tsv OUT/NAME.jsonl
python baseline/accuracy/neutral.py perl REPO rows.jsonl OUT/NAME.jsonl
python baseline/accuracy/score.py perl REPO rows.jsonl freecg=baseline.sqlite --out perl-NAME.json
```

ack needs `-e BUILD=1`, because its tests start the program that `make` builds. The tests of ExifTool are `t` without `-r`.

## Notebooks and pages

Only freeCG indexes Jupyter notebooks, HTML and CSS. The file tables of SpannerCG and CodeGraph 1.6.7 have no `.ipynb`, `.html` or `.css`. [web.json](web.json) has the counts.

| Project | Kind | Commit | Role | Links judged | Judged | Correct / found |
| --- | --- | --- | --- | ---: | ---: | ---: |
| LLMs-from-scratch | notebooks of a book | 5c08640 | tuned | 2,730 | 95% | **100.00** / **100.0** |
| ThinkDSP | notebooks and a module | 5191216 | tuned | 3,315 | 100% | **100.00** / **98.8** |
| segment-anything | one notebook under the size limit | dca509f | tuned | 50 | 100% | **100.00** / **100.0** |
| pytudes | puzzles, many cells | c92eb6a | held out | 10,734 | 96% | **99.97** / **99.7** |
| nlp-recipes | examples of a library | 7db6d20 | held out | 1,171 | 99% | **100.00** / **98.4** |
| **Notebooks together** | | | | 18,000 | 97% | **99.98** / **99.5** |
| dom-examples | plain pages of MDN | 142834e | tuned | 1,598 | 98% | **100.00** / **99.9** |
| bakerydemo | Django templates of Wagtail | 2d39302 | tuned | 503 | 100% | **100.00** / **100.0** |
| jQuery UI | demos and tests of a library | dcf1055 | tuned | 2,808 | 100% | **100.00** / **98.1** |
| healthchecks | Django templates with plain CSS | 54c16e9 | informed the rule | 6,328 | 98% | **100.00** / **99.3** |
| 50projects50days | 50 small plain pages | c92b0bc | informed the rule | 690 | 100% | **100.00** / **100.0** |
| ArchiveBox | Django templates with many shared sheets | 23fa979 | held out | 6,455 | 95% | **99.88** / **99.2** |
| **Pages and style sheets together** | | | | 18,382 | 97% | **99.96** / **99.2** |

**A name that several loaded sheets declare** has a link to its declaration in each of them, since all of them apply to the page. "Found" counts each pair of a use and a sheet, so a link to only one of three sheets scores one of three. The first version left such names out and found 71.6% in healthchecks and 85.6% over all, counted by use. healthchecks and 50projects50days were held out for that version. Their result led to the rule, so they no longer count as held out. ArchiveBox was scored once, and nothing was changed after it.

**The judge of notebooks** is pyright, as for Python. [cells.py](notebook/cells.py) writes the cells to a `.py` file, each line on its line of the notebook. IPython turns magics into Python. A cell that is still no Python is left out.

- Of the 291 notebooks, 18 are over the limit of 2 MB and are not indexed: 15 of 67 in ThinkDSP, 2 of 3 in segment-anything and 1 of 124 in pytudes, and none elsewhere. Outputs with sound and pictures make them large.
- Two notebooks of nlp-recipes are one line each. freeCG indexes only the file, and the judge does not read them.
- pytudes has two notebooks whose names differ only in letter case. On Windows the disk has one of them, so the first score compared the wrong file and gave 28 wrong links (99.74 / 99.76). The judge now reads the commit. freeCG was not changed.
- **Wrong:** 3 links, all in pytudes. A parameter or the variable of a comprehension leads to the variable of the notebook with that name.
- **Missed:** methods on values whose type freeCG does not know, and functions that several cells declare again.

**The judge of pages** is [judge.cjs](web/judge.cjs). There is no compiler for them. parse5 reads the pages, postcss the sheets, acorn the scripts, and the `URL` of Node resolves addresses. It shares no code with freeCG.

- It proves that the name is written there, that the page loads the file, and that the file declares the name. It does not prove that a browser applies the rule, or that a script runs.
- css-select also tests whether a selector with the class matches the element: 98.7% to 100% of the class uses with a link, 96.2% in healthchecks and 93.5% in ArchiveBox. The rest name a class that only works in another place of the page.
- The meaning of `{% extends %}`, `{% include %}`, `{% static %}` and of an address that starts with `/` is the same rule written twice, not Django itself. A name that a template tag touches is not judged.
- Function names that are passed without a call have no answer. Method calls in scripts of a page are not links of freeCG, and the judge does not count them.
- **Wrong:** 8 links, all in ArchiveBox. Two are mistakes of freeCG: `href="?"` in a part of a page led to the `index.html` of the folder of that part. That was fixed after the score, which was not raised for it. Six are right in the source, but the judge does not see the target: a tag directly behind an attribute, an element in `<noscript>`, and a script with tags in it.
- **Missed:** ids that a script looks up and several pages declare, and in ArchiveBox 14 links to files that a template includes inside a tag or a script.

30 random links of notebooks and 90 of pages were read by hand beside the source, 30 of them in ArchiveBox. All were right. So were 26 links of ArchiveBox for which the judge has no answer.

```sh
python baseline/accuracy/notebook/cells.py view REPO VIEW
python baseline/python-audit/oracle.py VIEW PYRIGHT_PACKAGE > oracle.jsonl
python baseline/accuracy/neutral.py lsp VIEW raw.jsonl oracle.jsonl
python baseline/accuracy/notebook/cells.py rows raw.jsonl rows.jsonl
python baseline/accuracy/score.py notebook VIEW rows.jsonl freecg=baseline.sqlite --out NAME.json
NODE_PATH=node_modules node baseline/accuracy/web/judge.cjs REPO pages.jsonl
python baseline/accuracy/web/score.py pages.jsonl baseline.sqlite --out NAME.json
```

`cells.py` needs IPython 9.4.0. The judge of pages needs parse5 7.2.1, parse5-htmlparser2-tree-adapter 7.1.0, css-select 5.1.0, postcss 8.5.3, postcss-selector-parser 7.1.0, acorn 8.14.1 and acorn-walk 8.3.4.

## Builds of Maven and Gradle

Only freeCG links the modules of a build. SpannerCG and CodeGraph 1.6.7 have no `.gradle` file in their graphs, read `.gradle.kts` only as Kotlin and keep `pom.xml` as a file without content. [builds.json](builds.json) has the counts for each sort of link.

| Project | Kind | Commit | Role | Links judged | Judged | Correct / found |
| --- | --- | --- | --- | ---: | ---: | ---: |
| dubbo | Maven, 130 poms | aa20c9b | tuned | 1,450 | 100% | **99.79** / **99.8** |
| maven | Maven, most poms are input of tests | 8e8579a | tuned | 119 | 29% | **100.00** / **100.0** |
| flink | Maven, 183 poms | b1fe7b4 | informed the rule | 1,654 | 98% | **99.46** / **92.9** |
| zookeeper | Maven, 21 modules | c26634f | held out | 125 | 100% | **100.00** / **100.0** |
| quarkus-http | Maven, 9 modules | 8ab241a | held out | 213 | 99% | **100.00** / **96.8** |
| **Maven together** | | | | 3,561 | 92% | **99.66** / **96.3** |
| junit5 | Gradle in Kotlin, catalog, convention plugins | 6430ba4 | tuned | 437 | 99% | **100.00** / **99.8** |
| kafka | Gradle in Groovy, one large script | 84caaa6 | tuned | 397 | 100% | **100.00** / **100.0** |
| detekt | Gradle in Kotlin, catalog, convention plugins | f951808 | held out | 365 | 99% | **100.00** / **97.5** |
| **Gradle together** | | | | 1,199 | 99% | **100.00** / **99.1** |

**Properties in profiles.** A property of Maven can be declared once more in a profile. freeCG links to the declaration of a build without options. A profile replaces it only if the file shows that it is active, not if that depends on an option, the JDK or the system. If the file leaves it open, there is no link.

flink led to this rule, so it no longer counts as held out. The first version had 98.65 / 94.7 there and missed the goal of 99%. It linked to profiles that were off, and it missed 72 dependencies on modules such as `flink-table-planner_${scala.binary.version}`, because a profile declares that property again. Now all 888 dependencies are found. What got worse is that fewer uses of properties in flink have a link, 398 of 523 and not 501, because most of its Scala version is left open by the rule: a profile that is active by default declares it again, and one for a newer JDK turns that profile off.

- **Wrong:** 9 links in flink and 3 in dubbo. In 10 of them the JDK 21 of the judge turned on a profile that replaces the value. The other 2 are uses in a profile that the judge did not run.
- **Missed in quarkus-http:** 7 uses of properties that only a profile declares.
- **zookeeper and quarkus-http** were scored once, after the rule was fixed, and nothing was changed after that. They test it only in part. zookeeper has 3 uses of a property that a profile declares, and quarkus-http 23. Neither has a module whose name contains a property.

**The judge is the build tool itself**, in a container of Maven 3.9 with JDK 21. The first run fetches plugins. The measurement ran again without a network and gave the same facts.

- **[Maven](builds/MavenJudge.java)** gives the file and line of each fact. A small extension reads the models after Maven has put them together. For the use of a property, the line is found in the text, and Maven says what the name means there. Each ran once as it is and once for each profile: 12 in dubbo, 2 in maven, 9 in zookeeper, and 13 in quarkus-http, where one cannot be read. flink ran without its profiles.
- **[Gradle](builds/judge.gradle)** has a line only for dependencies: the stack at the moment when one is added. For tasks, aliases, plugins and modules the text of the line must name the target, and Gradle must have it with that meaning. That proves less than a line from the tool.
- One module of detekt is read later than the others, since reading its configurations early breaks its build.
- **Not judged:** poms and scripts that no build reads, mostly input of tests (71% of the links in maven), and dependencies in profiles that were off.

**Loops over modules** are left out of "found", because freeCG does not run code. With them, Gradle has 85.22%, junit5 86.86% and detekt 72.41%. In detekt none of the 127 is a loop: Gradle gives only the name `build.gradle.kts` of a script, and the judge took four lines of the root script for lines of 32 other projects. freeCG has links for those four lines.

20 random links of dubbo, maven, junit5 and kafka and 30 of zookeeper and quarkus-http were read by hand beside the source, and all were right. Of 30 in flink and detekt, read before the rule for profiles, 29 were. The other one led to a profile that was off.

```sh
docker run -it -v REPOS:/src:ro -v $PWD/baseline/accuracy/builds:/judge:ro -v OUT:/out maven@sha256:3a4ab3276a087bf276f79cae96b1af04f53731bec53fb2e651aca79e4b10211e bash
bash /judge/maven.sh NAME /out/NAME.tsv PROFILE...
bash /judge/gradle.sh NAME /out/NAME.jsonl
OFFLINE=1 bash /judge/gradle.sh NAME /out/NAME.jsonl
python baseline/accuracy/builds/score.py OUT/NAME.tsv REPO baseline.sqlite --out NAME.json --list wrong
```

detekt needs `JUDGE_LAZY=detekt-gradle-plugin`.

## Lean

Only freeCG indexes Lean 4. The file table of SpannerCG has no `.lean`, and CodeGraph 1.6.7 left out every Lean file of a test repository. So there is one column. All ten measurements of the nine projects together give 99.3% correct and 88.7% found. Lean itself has 64% of the links in that. [lean.json](lean.json) has the counts.

The judge is the compiler: the `.ilean` file that it writes for each module names every constant that it resolved, with its place. "First result" is what a project gave before anyone had looked at it. Its mistakes were then used to improve freeCG, so "now" is not blind for these projects. Lean's own library and compiler were measured last, and one mistake was corrected after that.

| Project | Role | Links judged | First result | Now |
| --- | --- | --- | --- | --- |
| Batteries | tuned | 7925 | - | 99.96 / 90.5 |
| Aesop | tuned | 6128 | - | 100.00 / 87.0 |
| importGraph | tuned | 1543 | - | 100.00 / 75.9 |
| Plausible | tuned | 731 | - | 99.86 / 97.9 |
| Mathlib, 1 of 14 files | tuned | 124917 | - | 99.58 / 91.5 |
| Mathlib, 1 of 14 other files | held out | 135620 | 99.31 / 90.8 | 99.34 / 91.8 |
| CSLib | held out | 26284 | 99.53 / 92.2 | 99.77 / 93.2 |
| Verso | held out | 41244 | 98.87 / 79.0 | 99.37 / 86.2 |
| lean4lean | held out | 22822 | 99.16 / 67.1 | 99.89 / 68.4 |
| Lean 4.38.0-rc2 itself | held out, second round | 700899 | 99.24 / 88.3 | 99.24 / 88.4 |

In each project less than 1% of the links are wrong now, but only some projects reach 90% found. What is missing is mostly `x.f` where no source file states the type of `x`: hypotheses that a tactic makes, arguments of `fun`, and variables that Lean binds by itself. lean4lean is full of these. Only elaboration finds them, so freeCG leaves them out.

- Places without a constant in the `.ilean` file count as wrong if freeCG links them. Many are names in the syntax of a macro (`simp_to_model [contains]`), and some are right but not reported, such as a name in a quotation.
- For the token of some notations, such as `𝓝`, the compiler reports nothing in any file. Links there are unjudged.
- What `@[to_additive]` and similar attributes make has no declaration of its own. Its place is that of the declaration with the attribute.
- Mathlib was read whole, and scored on two samples of 1 in 14 files (by SHA-1 of the path).
- 30 random links of Credo were read by hand beside the source. All were right.

These figures are for a checkout without a build. If Lake has built the project, freeCG reads the same `.ilean` files that judge it here. Its score then says only that reading them works, and is no measure of accuracy: 97.2% to 99.96% found in eight projects.

What can be tested is a build that is out of date. In two projects 86 of 295 modules were edited after the build: lines and columns moved, up to 40 theorems renamed in each project, declarations added. freeCG read the old build, and the judge was a new build of the edited source.

| Project | Without a build | Old build | Old build that does not record its sources | New build |
| --- | --- | --- | --- | --- |
| Batteries | 99.96 / 90.5 | 99.92 / 93.8 | 99.92 / 93.8 | 99.79 / 99.6 |
| lean4lean | 99.89 / 68.4 | 99.92 / 78.8 | 99.92 / 78.6 | 99.97 / 100.0 |

None of the 16,121 links from the old builds was missing from the graph of the new one. Most of the 20 wrong links with a new build of Batteries are names that the judge gives to another declaration: `Batteries.Linter.unusedHavesSuffices` counts as the structure `Batteries.Linter`.

```sh
python baseline/accuracy/neutral.py lean REPO rows.jsonl REPO/.lake/build/lib/lean
python baseline/accuracy/score.py lean REPO rows.jsonl freecg=baseline.sqlite --out lean-batteries.json
```

## SQL

The judge is a database that has run the same files: PostgreSQL 16.16 or SQLite. After each file its catalog says which table, view, index, trigger, policy, type or function uses which other one. For bodies in PL/pgSQL it is [plpgsql_check](https://github.com/okbob/plpgsql_check), and a body in SQL is made again with `BEGIN ATOMIC`, which PostgreSQL resolves. The program that asks them is [sql.py](sql.py), the counts are in [sql.json](sql.json). SpannerCG has no `.sql` in its file table, and CodeGraph was not measured.

"First result" is what a held-out project gave before anyone had looked at it. Many of its mistakes were in the judge, which did not see views in PL/pgSQL or tables that got a new name in a later migration. So the column after it scores the same first build with the corrected judge. "Now" is after freeCG was corrected as well, so it is not blind. Each cell is correct / found.

| Project | Database | Role | Pairs judged | First result | First build, corrected judge | Now |
| --- | --- | --- | --- | --- | --- | --- |
| Chinook | PostgreSQL | tuned | 22 | - | - | 100.00 / 100.0 |
| Chinook | SQLite | tuned | 22 | - | - | 100.00 / 100.0 |
| Sakila | PostgreSQL | tuned | 178 | - | - | 100.00 / 100.0 |
| Sakila | SQLite | tuned | 102 | - | - | 100.00 / 100.0 |
| pg_partman | PostgreSQL | tuned | 132 | - | - | 100.00 / 100.0 |
| Supabase Storage, tenant | PostgreSQL | tuned | 126 | - | - | 100.00 / 100.0 |
| Supabase Storage, multitenant | PostgreSQL | tuned | 48 | - | - | 100.00 / 100.0 |
| Vaultwarden | PostgreSQL | tuned | 37 | - | - | 100.00 / 100.0 |
| Vaultwarden | SQLite | tuned | 38 | - | - | 100.00 / 100.0 |
| Lemmy | PostgreSQL | held out | 1173 | 93.89 / 81.0 | 97.76 / 89.3 | 99.22 / 98.0 |
| PostgREST tests | PostgreSQL | held out | 420 | 99.51 / 96.4 | 99.75 / 96.4 | 99.52 / 99.3 |
| pgmq | PostgreSQL | held out | 91 | 100.00 / 100.0 | 100.00 / 100.0 | 100.00 / 100.0 |
| Mattermost | PostgreSQL | held out | 221 | 99.53 / 96.8 | 99.53 / 96.8 | 99.53 / 96.8 |

Together the four held-out projects gave 96.31 / 87.31 at first, 98.54 / 92.23 with the corrected judge and 99.36 / 98.22 now. Lemmy decides that: it was at 81.0% found, and at 89.3% with the corrected judge.

- A link is a pair of objects, counted once per project. It is correct if the database had it after any of the files, and its target is a declaration that was in force then.
- It is judged only if the database knows both ends and could read the body. `CREATE TABLE a AS SELECT`, `x users%ROWTYPE` and the texts of `EXECUTE` leave no trace in a catalog, so links there are unjudged. So is everything in a file that the judge did not run, such as tests and copies for other dialects.
- Links that start at a file, such as those of `INSERT`, `DROP` or `ALTER TABLE` in a migration, are not judged either.
- What is missing in Lemmy and Mattermost is mostly `ALTER COLUMN c TYPE t` and `SET DEFAULT f()` on a table of an older file. That link starts at the migration, not at the table. The database also reports types that the text does not name, such as the enum behind `kind = 'select'`.
- Most links that count as wrong in Lemmy lead to the last version of a function, where the view had been dropped before that version came.
- MySQL and SQL Server were not judged by a server. The files of Chinook for them and for Db2 give the same links by name as the one for SQLite.
- The first results of the tuned projects were lower, for example 83.1 / 71.0 for pg_partman. They are not in the table, because the judge was built on the same projects at the same time.

```sh
python baseline/accuracy/sql.py CONFIG.json NAME... --list wrong --list missed --out sql-NAME.json
```

## TypeScript callbacks

Correct / found in percent before and after v57, with the number of wrong links. The table at the top has the first three and TypeORM. Four more public projects of other styles were added for this. Verdaccio and Vite were chosen before anyone looked at them. Their first result is below the table.

| Project | Commit | Role | Before | After |
| --- | --- | --- | --- | --- |
| Hono | as above | tuned | 99.97 / 84.0 (5) | 99.98 / 96.5 (5) |
| repo-176dd07 | as above | tuned | 99.96 / 95.5 (11) | 99.96 / 98.6 (11) |
| vscode-languageserver-node | as above | tuned | 99.83 / 91.4 (30) | 99.84 / 96.8 (30) |
| Excalidraw, a React app | c2afe49 | tuned | 100.00 / 95.1 (1) | 100.00 / 96.2 (1) |
| Changesets, a command line tool | 808bb6e | tuned | 100.00 / 77.0 (0) | 100.00 / 98.9 (0) |
| TypeORM | as above | held out until now | 100.00 / 96.1 (0) | 100.00 / 99.5 (0) |
| Verdaccio, an Express server | bad4f6a | blind at first | 99.31 / 88.3 (132) | 99.37 / 97.2 (132) |
| Vite, `packages/vite` only | 073b941 | blind at first | 99.78 / 90.8 (26) | 99.79 / 94.8 (26) |

- The first blind result was 99.32 / 89.5 (132) for Verdaccio and 99.78 / 94.8 (27) for Vite. After it, links through `import * as a; export { a }` and `export { default as b } from` were added and one wrong link through `Omit` was removed. So these two are no longer blind, and neither is TypeORM, whose wrong and missed links were read during the work.
- The compiler was TypeScript 5.9.3. The packages of a workspace were mapped to their source, since they were not built.
- Most links that Hono still lacks need a conditional type: the overload of `c.req.param()` and the client that is inferred from the routes.
- Nodes and links of files in other languages are the same in all 127 projects.
- The second reading costs time and memory (Hono and TypeORM: median of 7 alternating rounds, VS Code: 3):

| | Before | After |
| --- | --- | --- |
| Hono | 0.56 s, 110 MiB | 0.70 s, 138 MiB |
| TypeORM | 1.64 s, 224 MiB | 2.05 s, 257 MiB |
| VS Code | 27.8 s, 2,283 MiB | 38.4 s, 2,548 MiB |

The processor time of VS Code rose from 164 to 262 s. The largest part, 33 s, is that each file is parsed a second time.

## Library jars for Java, Kotlin and Scala

The tables at the top are for a machine without library jars. If a build has downloaded them, freeCG takes [types from them](../../rust/extraction/README.md#library-jars). Below are the same projects, judge and rule, with the jars that their build files name and that Maven Central or Google's repository has (263 of 320 libraries). Without jars the new build gives the "before" figures exactly.

| | Links | Correct / found before | Missed | Correct / found with jars | Missed |
| --- | ---: | ---: | ---: | ---: | ---: |
| Java (9) | 287,351 | 99.95 / 98.66 | 3,856 | 99.95 / **98.71** | 3,721 |
| Kotlin (5) | 78,861 | 99.96 / 96.98 | 2,383 | 99.97 / **98.94** | 834 |
| Scala (5) | 11,376 | 99.67 / 96.05 | 449 | 99.67 / 96.05 | 449 |
| ktlint 21c3b05, held out | 13,552 | 100.00 / 97.44 | 347 | 100.00 / **99.42** | 78 |
| jimfs 00c9adc, held out | 7,538 | 99.99 / 97.43 | 194 | 99.99 / **99.71** | 22 |
| clikt 90522c5, held out | 4,365 | 99.89 / 98.88 | 49 | 99.89 / 98.88 | 49 |

The held-out projects were scored once, and extraction and linking were not changed after that.

- **Few projects gain much.** Kotlin gains 1.96 points, nearly all in detekt (93.0 to 98.7), whose tests use AssertJ and whose rules use the Kotlin compiler. Most code calls its own methods on its own types, so Java gains 0.05 points and Scala nothing.
- No project has more missed links than before. In all there are 1,838 new links, and 3 are gone. Two of those were wrong. The third, `getParams(symbol)` after `symbol as KaFunctionSymbol` in detekt, is right and now missed: a cast that stands alone does not change a type in freeCG.
- **New "wrong" links:** 2 in HikariCP and 1 in KotlinPoet. They are right by the source, but the judge ran without javassist and jimfs and could not see them.
- 30 random new links were read beside the source. None looked wrong.

```sh
freecg index --cache EMPTY --repo REPO
python baseline/accuracy/score.py kotlin REPO rows.jsonl freecg=baseline.sqlite --out kotlin-detekt.json
```

With an empty home folder for "before" and one with the jars in `.m2/repository` for "with jars" (`USERPROFILE` on Windows, `HOME` elsewhere).

## Emacs Lisp

Only freeCG indexes Emacs Lisp. The file tables of SpannerCG and CodeGraph 1.6.7 have no `.el`. The five projects together give 99.84% correct and 89.2% found. [elisp.json](elisp.json) has the counts.

The judge is Emacs 30.1 itself, in batch mode. [judge.el](elisp/judge.el) loads each file and the libraries that it needs, reads the source with positions, expands every macro, and asks Emacs where it found each function, variable, face and type. No test is run. It shares no code with freeCG.

| Project | Kind | Commit | Role | Links judged | Judged | Correct / found |
| --- | --- | --- | --- | ---: | ---: | ---: |
| Magit | Git client | 746581d | tuned | 5,878 | 97% | **100.00** / **99.9** |
| Swiper | completion and search | 7b267e2 | tuned | 2,748 | 99% | **100.00** / **100.0** |
| dash | list library with many macros | d746dd9 | tuned | 2,785 | 99% | **100.00** / **22.4** |
| Projectile | project navigation | 00eec4c | held out | 6,613 | 99% | **99.98** / **99.0** |
| lsp-mode | language server client | 0670e55 | held out | 4,976 | 92% | **99.42** / **95.1** |

"Judged" is the share of freeCG's links for which Emacs has an answer. The held-out projects were scored once, with the build of commit 81e58fe. Extraction and linking were not changed after that. Together they give 99.71 / 97.4.

- **dash is far below 90%.** All of its 2,162 missed links are in one file, `dev/examples.el`. Each example there is an argument of the macro `defexamples`. That macro neither declares its arguments as code nor shows it in its expansion, so freeCG leaves them out. The four other projects together have 98.5% found.
- **Macros of the project.** A use in the arguments of such a macro has a link only if the macro's `(declare (debug ..))` or its backquoted text shows that the argument is evaluated. The macro itself is always linked.
- **Quoted names.** Emacs knows the target of `'name`, but not whether a name is meant. Where the parameter of the called function takes a function, or a core function such as `add-hook` does, the name counts like any use. Elsewhere it can confirm a link, but does not count as missed.
- **Wrong:** 51 links. For 47 the judge gives the wrong line, and the link is right for a reader: 45 in lsp-mode lead to a function that has the name of a `cl-defstruct` in the same file, and 2 in Projectile get the line of a variable of that name or of a documentation text. The other 4 are mistakes of freeCG: 3 lead to a method in a client file instead of the generic function, and 1 to a function that `cl-letf` replaces. The score was not corrected for this.
- **Missed** in the held-out projects: 307 links. Some are uses of those same names. Others are in arguments of project macros without a declaration, or names that `:constructor` or a macro makes.
- 7 of the 183 files of lsp-mode did not load, because of libraries that we did not add. Their links are unjudged. In Swiper 7 of the 94 forms of `ivy-test.el` did not expand.
- What a macro makes under a name that is not written in the source is in neither figure. Variables are not in "found", as in the other languages. With them the five projects have 99.9, 99.9, 22.7, 98.9 and 95.8.
- 34 random links of the held-out projects and 44 of Magit and Swiper were read by hand beside the source. All were right.

```sh
docker run --rm --network none -v LIBRARIES:/deps:ro -v $PWD/baseline/accuracy/elisp:/judge:ro -v BUILT:/out IMAGE bash /judge/judge.sh --libraries
docker run --rm --network none --cpus 4 --memory 6g -v REPOS:/src:ro -v BUILT:/deps:ro -v $PWD/baseline/accuracy/elisp:/judge:ro -v OUT:/out IMAGE bash /judge/judge.sh NAME
python baseline/accuracy/neutral.py elisp REPOS/NAME rows.jsonl OUT/NAME.jsonl
python baseline/accuracy/score.py elisp REPOS/NAME rows.jsonl freecg=baseline.sqlite --out elisp-NAME.json
```

`IMAGE` is `silex/emacs@sha256:c72027a80253b7ccd1dea87647c4dc38dece59bbb90beb0c4ae3b81cecc63a00`. `LIBRARIES` has one clone for each library in [elisp.json](elisp.json), at the commit given there. `judge.sh` needs line ends of Unix.

## Run it

```sh
python baseline/accuracy/neutral.py jvm REPO rows.jsonl oracle.tsv
python baseline/accuracy/score.py java REPO rows.jsonl freecg=baseline.sqlite spannercg=spannercg.db codegraph=codegraph.db --out java-gson.json --judged judged.jsonl
python baseline/accuracy/sample.py REPO=judged.jsonl --tool freecg --state wrong
python baseline/accuracy/summarize.py PROJECTS.tsv RESULTS REPOS TIMES summary.json
```

`neutral.py` turns the output of the oracles in `baseline/*-audit` into one format. For TypeScript, `ts-audit/audit.cjs --dump rows.jsonl` writes it directly. For VB.NET, `oracle --plain CACHE ROOT OUT.json PROJECT...` of `dotnet-audit` binds the source without MSBuild, and `neutral.py dotnet` reads its output.
