# Install, upgrade and roll back

For `freecg` on one machine. For a shared server see the [team server guide](team-server.md).

The steps below were run on Windows and on Linux with published versions, last from 0.3.0-beta.2 to 1.0.0 and back. [Scripts and results](../baseline/drills/README.md).

## Install

- Download the archive for your system and `SHA256SUMS` from the [releases page](https://github.com/getfreecg/freeCG/releases) into one directory.
- Check it. On Linux run `sha256sum --check --ignore-missing SHA256SUMS`. On Windows compare `(Get-FileHash ARCHIVE).Hash` with the file.
- To check who built it, run `gh attestation verify ARCHIVE --owner getfreecg`. Up to 1.1.0 the owner is `NotoriousPyro`, where the repository was before.
- Unpack it and put `freecg` on your PATH. It needs Git and nothing else.
- Run `freecg index` in a checkout to try it.

## Upgrade

- Stop agents and dashboards that run `freecg`. Windows does not replace a running program.
- Keep a copy of the old program.
- Put the new program in its place. Keep the cache.

What happens next:

- If the new version links code differently, the first use of each checkout parses every file again. For the 1,256 files of this repository that took about 5 to 12 seconds.
- Answers include uncommitted edits as before.
- The index of the old version stays until the next commit, so that both programs work. From 1.1 on, parsed files take less space: here the cache shrank from 96 MB to 71 MB.
- From 2.0.0 to 2.0.1 the graph of a commit stays, but parsed files are kept in a new way. So a large Lean project reads all its files once more after the first edit.
- 2.0.2 links some code differently than 2.0.1, so each checkout is parsed once more.
- 2.0.3, 2.1.0, 2.2.0 and 2.3.0 keep the indexes and parsed files of 2.0.2.
- 2.4.0 links PHP differently and also reads CUDA and Metal, so each checkout is parsed once more.
- Two builds can print the same version between releases. Compare their SHA-256 if you must tell them apart.

## Roll back

- Stop `freecg` and put the old program back.
- The old version finds its own indexes. It parses nothing again and answers as before.
- Both versions can use one cache, also in turns.

0.2.0-beta.1 has no `report` and no `dashboard`.

## The cache

It holds names, signatures and comments from your source, and from 2.3.0 on in projects of 4,096 files or more also the text of up to 64 files that you edited. It is a folder of your user account:

| System | Folder |
| --- | --- |
| Windows | `%LOCALAPPDATA%\freecg` |
| macOS | `~/Library/Caches/freecg` |
| Linux and WSL | `$XDG_CACHE_HOME/freecg`, or `~/.cache/freecg` if that is not set |

To use another folder, set the environment variable `FREECG_CACHE` to its full path, or pass `--cache DIR` to one command. The folder has to exist and to be outside of the checkout. Windows and WSL each have their own.

Your agent and the commands you type share an index only if they use the same folder. So set the variable for both, or pass the same `--cache` to both. If you change neither, they share the default folder.

| Below it | Holds |
| --- | --- |
| `freecg-local-v1` | Indexes of your checkouts. freeCG builds them again when needed |
| `freecg-log-v1` | What freeCG did, if a project [asks for it](../rust/cli/README.md#find-out-why-freecg-is-slow-or-large). It has no code or names |
| `freecg-repositories-v1` | The repository list of the dashboard |
| `freecg-team-v1` | Graphs that the dashboard fetched from a team server |
| `freecg-sync-v1` | Graphs from `freecg fetch`. Offline use depends on them |
| `freecg-build-*` | Work in progress. The next index build removes what a killed one left |

The databases in `freecg-local-v1` are SQLite files. `HASH` stands for a clone, a commit or a checkout:

| File | Holds |
| --- | --- |
| `freecg-v1-HASH/baseline.sqlite` | The graph of one commit. All worktrees of the clone share it |
| `extract-v3-HASH.sqlite` | Parsed files of a clone, so that an unchanged file is not parsed again. Up to 2.0.0 this was `extract-v2`, which is removed when nothing was written to it for 7 days |
| `overlay-HASH.sqlite` | What the uncommitted edits of one checkout change |
| `*.links` | Links of a large project, so that the first edit after a start does not link all files again. The one of a checkout has the text of files with uncommitted edits |

- **Clean:** freeCG removes the graph of a commit when no worktree of the clone uses it any more. The files of a clone that you deleted stay. To remove everything, stop every `freecg` process and delete `freecg-local-v1`.
- **Back up:** you do not have to. To save the time of a new index, copy the whole directory while no `freecg` process runs. A copy also works in another place.
- **Killed while indexing:** run the command again.

## A damaged cache

We cut files short, emptied them and flipped single bits. No answer was wrong.

- Damaged parse results are ignored and made again.
- A damaged index gives an error that names the directory to delete. Delete it and run the command again.
- In 0.2.0-beta.1 the error only says `inconsistent data`. The remedy is the same.

## Move from SpannerCG

- `freecg migrate` shows a plan. `freecg migrate --write` creates `freecg.json` and nothing else.
- The `.spannercg` directory, `spannercg.json` and the agent settings were byte for byte the same afterwards, also after indexing and an MCP session.
- To go back, start the old server again.

## Plugin

The [plugin](../plugin/README.md) does not contain the program, so upgrade both. Adding the marketplace and installing the plugin from the public repository worked in Claude Code 2.1.354 and Codex 0.179.0. No agent was run with it in this test.

## Not supported

- Upgrading the program from within. There is no `freecg upgrade`.
- Repairing a damaged index in place.
- Deleting the indexes of one old version only.
- Caches inside a checkout.
- Upgrades on macOS were not tested.
