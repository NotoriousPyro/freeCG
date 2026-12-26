# freeCG command line, MCP server and language server

`freecg` indexes a Git checkout into a local SQLite graph and answers questions about it, on the command line, for an agent over MCP or for an editor over LSP. It needs Git on PATH. It does not need Node, a database server or an account.

The [progress tracker](../../PROGRESS.md) lists known differences from SpannerCG, the program that freeCG started from. This guide calls it the reference.

## Install

Download the archive for your system from the [releases page](https://github.com/getfreecg/freeCG/releases), check it against `SHA256SUMS`, unpack it and put `freecg` on your PATH. To build it instead, use stable Rust and a C/C++ toolchain:

```sh
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-cli
```

## Use it from an agent

Add this server to your agent's MCP settings. freeCG never edits them for you. [Connect your agent](../../docs/agents.md) has the format for each one.

```json
{"mcpServers": {"freecg": {"command": "freecg", "args": ["mcp"]}}}
```

The server uses the client's workspace folder, or `--repo DIR`. Every tool also takes `projectPath` for another checkout or worktree. Answers include uncommitted edits. On Windows a file watcher lets unchanged checkouts skip the scan.

| Tool | Answers |
| --- | --- |
| `freecg_explore` | A question, or symbol and file names: line-numbered source grouped by file, the call path between named symbols, dependents and the tests that reach them |
| `freecg_search` | Symbols by name, ranked as in the reference |
| `freecg_node` | A symbol with source, callers and callees, or a file with its dependents |
| `freecg_callers`, `freecg_callees`, `freecg_impact` | Call relationships and what a change affects |
| `freecg_files`, `freecg_status` | Project layout, index size, incomplete files, Lean files with links from the compiler, library jars read for types |

`--traversal csr` is experimental. It reads the call graph of the committed baseline from a snapshot in memory, which costs memory and is not known to be faster overall. `freecg_status` shows how often it was used.

Between questions the server keeps in memory what makes the next edit fast, which can be gigabytes in a large project. After five minutes without a request it gives that back, and the next edit takes longer once.

For a question in plain words, `freecg_explore` also reads the messages of the last 4,000 commits and the files that they changed ([what it brings](../../baseline/plain-questions/README.md#what-earlier-commits-say)). The server reads them once for each new commit. A shallow clone has fewer of them, and nothing is downloaded.

Names map to the reference by prefix: `spannercg_search` is `freecg_search`. `freecg_explore` has no `repo` parameter, attached graphs or drift notices.

## Use it from an editor

`freecg lsp` is a language server over standard input and output, for all languages that freeCG indexes. It uses the same index as `freecg mcp` and brings it up to date before each answer.

| Request | Answer |
| --- | --- |
| Go to definition | The declaration that the name under the cursor is linked to |
| Find references | The places with a link to it |
| Symbols of a document, or of the workspace | Declarations in a file, or up to 100 by name, ranked as in `search` |
| Incoming and outgoing calls | Call hierarchy |

The folder has to be in a Git checkout with a commit. The server takes the workspace folders of the editor, or `--repo DIR`. A file in another checkout is answered from the index of that one.

**Visual Studio Code:** the extension in [editors/vscode](../../editors/vscode/README.md). It is not in the Marketplace yet.

**Neovim** 0.11 or later, in `init.lua`:

```lua
vim.lsp.config("freecg", {
  cmd = { "freecg", "lsp" },
  filetypes = { "typescript", "python", "rust", "vb" },
  root_markers = { ".git" },
})
vim.lsp.enable("freecg")
```

**Helix**, in `languages.toml`. Name the servers that you want to keep for the language too:

```toml
[language-server.freecg]
command = "freecg"
args = ["lsp"]

[[language]]
name = "python"
language-servers = ["pyright", "freecg"]
```

**Another client** starts `freecg` with the argument `lsp`, talks LSP 3.17 over its standard input and output, and sends its folder as `workspaceFolders` or `rootUri`. An added `--stdio` is accepted.

What to expect:

- **It does not check types.** There are no diagnostics, completions or hover texts. freeCG leaves out a link that it is not sure of, so an empty answer means "not known", not "unused". For a language that has a server with its compiler, that one knows more. freeCG helps where there is none, where the project does not build, and across languages.
- **Local variables and parameters have no answer.** Most uses of fields and properties have none either. Of 200 random names in TypeORM, 102 led to the right place, 1 to a wrong one and 97 had no answer.
- **Unsaved changes.** The graph knows the files on disk. The server compares each open document with its file. A line without changes keeps its answers, also if it moved. There is no answer for a changed line, for a line that could be one of several between two changes, or for a declaration on such a line. New links appear when the file is saved.
- **First index.** While it runs, a request waits for up to 1.5 seconds, then the answer is empty and the editor shows a message once. After a save, an answer waits for up to 10 seconds.
- **Speed.** On Windows a file watcher lets an unchanged checkout skip the scan, and an answer takes a few milliseconds. On Linux and macOS each request scans the checkout first.
- **No answers** in notebooks and in files that end lines with a lone carriage return. Files that Git ignores are not indexed.

## Use it from a shell

```sh
freecg index
freecg search sum
freecg callers "<id from search>"
```

Commands print JSON. Errors go to stderr with a nonzero exit status. Each command first picks up local changes.

| Command | Result |
| --- | --- |
| `index` or `status` | Node count, files parsed, changed paths, incomplete files and project settings |
| `search TERM` | Ranked `nodes`. Use a returned ID verbatim in the other commands |
| `node ID` | One `node` or null |
| `callers ID` or `callees ID` | `edges` and their `nodes`: calls first, then imports, new objects and other uses, such as a function in the statement of a Lean theorem. See `kind`. Repeated ones stay separate |
| `report FILE` | One HTML page about the checkout. It runs no script and loads nothing from the network |
| `dashboard` | Serve a page on this machine with search across repositories, branches and tags |
| `hooks install` or `hooks remove` | Let Git start an index after an operation, or stop that |
| `migrate` | How to move a checkout from spannercg |

`--limit` takes 1 to 1000, default 20. `--repo DIR` selects a checkout. `--cache DIR` replaces the [per-user cache directory](../../docs/upgrading.md#the-cache) with another existing, private directory outside the checkout, and so does the environment variable `FREECG_CACHE` for all commands. The option wins over the variable. The cache holds names, signatures and comments from your source.

Worktrees of one clone share the index of a commit. Each keeps its own changes private. A nested Git repository or submodule is a separate checkout.

### Index after Git operations

```sh
freecg hooks install
```

After that, a commit, a switch of branch, a merge, a pull or a rebase starts an index in the background, so that it can be ready before the first question. This is off unless you run the command, once for a clone and all its worktrees.

- Git does not wait for it. It runs at low priority, two seconds after the last operation, one checkout at a time.
- It only acts on a clone that was indexed before with the same cache.
- Hooks that are already there keep working. freeCG adds a few marked lines at the top of a shell script, and `freecg hooks remove` takes out only those. If `core.hooksPath` is set, for example by Husky, or a hook is no shell script, it changes nothing and prints the line to add.
- Edits without a Git operation are still picked up by the next question.

## Project settings

An optional `freecg.json` in the checkout root adjusts what is indexed and shown first:

```json
{"extensions": {".tpl": "php"}, "exclude": ["static/"], "include": ["Tools/"], "aside": ["old/"]}
```

`extensions` maps a file extension to a supported language. `exclude` drops files that Git tracks. `include` adds files that Git ignores. Patterns use `.gitignore` syntax. `aside` names code that stays indexed but gives way to the rest, such as an old implementation or vendored code. Answers show it if the question names its path, or if nothing else fits. Callers and other links are complete either way, and a change to this setting needs no new index. Files that the `.gitattributes` in the root marks `linguist-generated` or `linguist-vendored` are set aside as well. To undo that for some, add a pattern such as `"!dist/kept.js"` to `aside`. Built-in exclusions such as `node_modules` cannot be included. `freecg_status` reports entries it ignored and settings it does not know.

### Settings of your own

To keep settings out of the repository, put them in `.git/info/freecg.json` of the clone. Git never commits files there. In a very large repository, write it before the first index, for example `{"exclude": ["data/", "third_party/"]}`. This file is used instead of `freecg.json`, not in addition, and applies to all worktrees of the clone.

### Find out why freeCG is slow or large

`"log": true` in the settings makes freeCG note what it does in this project. It is off by default. The setting needs no new index, but a running MCP server first sees it at the next question. Once on, the log of a process also covers other projects that it opens, and stays on until the process ends.

```sh
freecg log
```

prints it. Pass the same `--cache` as the MCP server does, if it has one. Each line has the time, the process, its memory now and at most since the line before, how much it has read from the disk, and the step, such as `all files are needed` with the reason. On macOS the memory and the reads are 0.

A line can only hold fixed words of freeCG and numbers. No code, names, paths or questions get in, so you can add it to an issue. The files are `activity.log` and `activity-old.log` in `freecg-log-v1` of the cache, together at most about 8 MB. Nothing is sent anywhere.

### A folder with several checkouts

If the client's workspace folder is not in a Git checkout, its `freecg.json` can name the checkouts to use:

```json
{"checkouts": ["app", "services/api", "../shared-lib"]}
```

Paths are relative to that folder or absolute. The MCP server answers from the first one that exists. If there are several, each such answer says which one it used and names the others, and an agent can pass a name from the list as `projectPath`. One call always answers from one checkout. Without the setting, the error names the checkouts directly in the folder. Inside a Git checkout `checkouts` has no effect, so a cloned project cannot lead to other folders.

## Move from spannercg

`freecg migrate` prints a plan and changes nothing. `freecg migrate --write` creates `freecg.json` from `spannercg.json` and never overwrites one. Without `freecg.json`, the old file is read directly. The `.spannercg` database and your agent settings stay as they are, so you can go back at any time. Remote Spanner settings have no equivalent and are listed as unused.

## Server and offline use

The [team server guide](../../docs/team-server.md) shows how to run a server. Put the token in `FREECG_TOKEN`. The CLI never takes it as an argument.

```sh
freecg list --server graphs.example.com:7000
freecg list --port 7000
freecg search sum --port 7000 --repository NAME --generation 2
freecg fetch --cache ../freecg-cache --repository NAME --port 7000 --generation 2
freecg search sum --cache ../freecg-cache --repository NAME
freecg search sum --cache ../freecg-cache --repository NAME --repo ../example
freecg rollback --cache ../freecg-cache --repository NAME
```

- `--server HOST:PORT` reaches any machine and always uses TLS. The certificate has to be valid for `HOST` and come from an authority that your system trusts, or from one in the PEM file of `--ca FILE`. The token is sent after that check, which cannot be turned off.
- `--port PORT` reaches a server on this machine without TLS. `--server PORT` means the same.
- `list` returns the repositories and generations your token can see. Server queries need both values.
- `fetch` downloads a delta when the server has one, otherwise the whole graph. `refresh` forces a whole download.
- With `--repository` and no server, queries read the fetched graph without a server or token. Adding `--repo` includes that checkout's private changes, which are never sent.
- `rollback` swaps the last two fetched graphs.
- Fetched data lives in `freecg-sync-v1` inside the cache directory, which must be outside any Git checkout. Dedicate a cache to one server and principal. See the [sync notes](../sync/README.md) for retention and revocation.

Server results omit node `attributes` and edge `metadata`. Server searches accept at most 256 bytes and a limit of 50. The server refuses a call query when the node has more than 256 edges of any kind in that direction, whatever the limit.

## Dashboard

`freecg dashboard` prints its address and runs until you press Ctrl+C. `--port` fixes the port. Otherwise the system picks a free one.

The first page is an overview of every clone that freeCG has opened with the same cache: when its index last changed, at which branch and commit, how large it is, its main languages, how many files have errors and may miss links, and whether commits have been made since. To add a clone, run `freecg index` in it. A click opens a repository, and the logo leads back.

The branch list starts with the checkouts on disk, which include uncommitted changes. Branches and tags show committed files only. They use the `freecg.json` of that commit.

`--server HOST:PORT`, or `--server PORT` for one on this machine, also lists the repositories of a running [team server](../../docs/team-server.md), with the token from `FREECG_TOKEN`. The page stays on your machine and never sees that token. The dashboard asks the server and never contacts PostgreSQL. It downloads a graph once per generation, then only the changed files if the server still holds the previous one, and searches its own copy. It requests source file by file, and only if your token may read source and the file is at most 128 KB. A graph over 64 MB cannot be downloaded.

The server shows one published generation per repository name. To offer several branches or tags, publish each one under its own name with `@`, such as `shop@main` and `shop@v1.2`. The dashboard lists them as versions of `shop`. Each name needs its own grant.

Each version gets its own index in the cache, about as large as the one for a checkout. freeCG does not delete old ones. You can delete the cache directory while no freecg process runs, and freeCG builds what it needs again. See [upgrades and the cache](../../docs/upgrading.md).

The server listens on 127.0.0.1 and only reads. Each start creates a random token, which is the part of the address after `#`. Requests for data fail without it.

## Compared with the TypeScript program

No native command starts Node. These parts of SpannerCG are not in freeCG:

| SpannerCG | freeCG |
| --- | --- |
| `index`, `sync`, `status`, `query`, `callers`, `callees` | `index` and `status` also pick up edits. `search` replaces `query` |
| `explore`, `impact`, `files` | MCP tools only |
| `node NAME` | `node ID` in the shell. The MCP tool takes names |
| `status --html` | `report` for one checkout |
| `status --dashboard`, with code search | `dashboard`, for clones on this machine and for a team server |
| `install`, `uninstall`, `upgrade` | The [plugin](../../plugin/README.md) or a release archive |
| `affected`, `census`, `prompt-hook` | None |
| `daemon`, `unlock` | Not needed |
| `connect`, `setup`, `repos`, `drop-repo` and everything else for Spanner | None. The [team server](../server/README.md) uses files or PostgreSQL |

SpannerCG's sources left this repository after commit [81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c). The comparisons under `baseline/` use its [saved answers](../../baseline/saved/README.md), and Node drives the PostgreSQL and sync tests.

## Limits

- Calls are resolved from syntax without type checking, so dynamic calls can be missing. A file with syntax errors keeps the symbols that could be recovered and is listed as incomplete.
- Files over 2 MB are skipped (over 1 MB in the reference). Git repositories in the reftable format are not supported.
- Searches of a fetched graph use fixed weights and can order results differently from local search.

## Tests

`cargo test --manifest-path rust/Cargo.toml --locked -p freecg-cli` drives the commands, the MCP server and the language server through edits, a merge conflict, linked worktrees and migration. `python baseline/mcp_compare.py` compares MCP output with the reference, built from that commit, from which `freecg_explore` differs on purpose. `python rust/smoke.py ARCHIVE REPOSITORY` installs a release archive into a clean directory with only Git on PATH.
