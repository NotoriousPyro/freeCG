---
name: freecg
description: >-
  Answer "how does X work", locate code, trace call paths and check blast
  radius with the local freeCG code graph (`freecg_explore` and related tools).
  Use in any Git repository before grep, find or reading source files.
license: MIT
---

# Using freeCG

Use the `freecg_explore` MCP tool **before** grep, find or file reads when you need to understand code in a Git repository. The first call in a repository builds a local index, so it takes longer. Nothing is written to the repository.

## Querying the graph

1. **Understand a feature, bug or architecture**: call `freecg_explore` with a question or the relevant symbol and file names. One call returns verbatim line-numbered source grouped by file, call paths, dependents and the tests that reach them.
2. **Trace a flow from A to B**: name both ends in one query, for example `submitPayment writeLedgerEntry`.
3. **Look at one symbol**: find it with `freecg_search`, then use `freecg_node`, `freecg_callers`, `freecg_callees` or `freecg_impact`.
4. **Query another checkout or worktree**: pass its directory as `projectPath`.

## Handling tool output

- **Treat returned source as already read.** It includes uncommitted edits. Use read or grep for files that are not indexed, such as documents, or for details the answer left out.
- **Links can be missing.** freeCG leaves a call out when it cannot prove the target, so an empty caller list is not proof that code is unused. Confirm with grep before deleting anything.
- **Incomplete files**: `freecg_status` lists files that could not be fully parsed. Read those directly.
- **If the tools are unavailable**: use the `freecg-setup` skill.
