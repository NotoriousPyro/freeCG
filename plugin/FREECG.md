## freeCG

In a Git repository, reach for `freecg_explore` BEFORE grep, find or reading source files when you need to understand code:

- **Questions, call flows and blast radius**: call `freecg_explore` with a question or symbol and file names. One call returns verbatim line-numbered source (safe to edit from), call paths including dynamic dispatch, dependents and the tests that reach them. Uncommitted edits are included.
- **One symbol**: use `freecg_search`, `freecg_node`, `freecg_callers`, `freecg_callees` or `freecg_impact`.
- **Another checkout or worktree**: pass its directory as `projectPath`.
- **Tools missing**: if the `freecg` program is not installed, use the `freecg-setup` skill.

Outside a Git repository, and for text that is not code, use your built-in tools.
