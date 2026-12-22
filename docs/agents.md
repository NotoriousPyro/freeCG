# Connect freeCG to your agent

Any agent that speaks MCP over standard input and output can use freeCG. The command is `freecg mcp`. No account, key or server is needed, and freeCG never edits your agent's settings.

## Let the agent do it

Paste this into your coding agent:

```text
Set up freeCG, a local code graph that you use through MCP.

1. Run `freecg --version`. If it is missing, ask me before you download anything.
   Then take the archive for this system from
   https://github.com/NotoriousPyro/freeCG/releases, compare it with SHA256SUMS
   of the same release, stop if they differ, and put `freecg` on my PATH.
2. Run `freecg status` in a Git repository. It must print JSON.
3. Add an MCP server named "freecg" to your own settings: command `freecg`,
   argument `mcp`, transport stdio. The format for each agent is in
   https://github.com/NotoriousPyro/freeCG/blob/main/docs/agents.md
   Show me the change before you save it and keep my other servers.
4. Tell me to restart you if you need it. Afterwards call `freecg_status`
   and tell me how many files it indexed.
```

## Do it yourself

Claude Code, Codex, Gemini CLI and Antigravity can install the [plugin](../plugin/README.md), which includes the server. Otherwise add the server as below. If `freecg` is not on the PATH that your agent sees, write its full path as the command. Apps started from the desktop often have a shorter PATH than your shell.

| Agent | Where | Checked |
| --- | --- | --- |
| Claude Code | `claude mcp add --scope user freecg -- freecg mcp` | Used |
| Codex | `codex mcp add freecg -- freecg mcp`, or [TOML](#codex) in `~/.codex/config.toml` | Used, with the TOML entry |
| Mistral Vibe | [TOML](#mistral-vibe) in `~/.vibe/config.toml` | Used |
| Cursor | [JSON](#cursor-and-gemini-cli) in `~/.cursor/mcp.json` | From its [documentation](https://cursor.com/docs/mcp) |
| Gemini CLI | [JSON](#cursor-and-gemini-cli) in `~/.gemini/settings.json` | From its [documentation](https://geminicli.com/docs/reference/configuration/) |
| VS Code | [JSON](#vs-code) in `.vscode/mcp.json` or your user profile | From its [documentation](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) |
| OpenCode | [JSON](#opencode) in `opencode.json` | From its [documentation](https://opencode.ai/docs/mcp-servers/) |
| Zed | [JSON](#zed) in `settings.json` | From its [documentation](https://zed.dev/docs/ai/mcp) |

"Used" means that the agent has answered questions with freeCG. The others follow the agent's documentation of December 2026 and were not tried. If one is wrong, please [open an issue](https://github.com/NotoriousPyro/freeCG/issues).

### Codex

```toml
[mcp_servers.freecg]
command = "freecg"
args = ["mcp"]
startup_timeout_sec = 30
tool_timeout_sec = 300
```

The first question in a large repository waits for the index, so a long tool timeout helps.

### Mistral Vibe

```toml
[[mcp_servers]]
name = "freecg"
transport = "stdio"
command = "freecg"
args = ["mcp"]
startup_timeout_sec = 30
tool_timeout_sec = 300
```

### Cursor and Gemini CLI

```json
{"mcpServers": {"freecg": {"command": "freecg", "args": ["mcp"]}}}
```

### VS Code

```json
{"servers": {"freecg": {"type": "stdio", "command": "freecg", "args": ["mcp"]}}}
```

### OpenCode

```json
{"mcp": {"servers": {"freecg": {"type": "local", "command": ["freecg", "mcp"]}}}}
```

### Zed

```json
{"context_servers": {"freecg": {"command": "freecg", "args": ["mcp"]}}}
```

### Windows and WSL

An agent inside WSL needs the Linux program, and an agent on Windows the Windows one. The Windows program cannot read repositories in the Linux file system.

## Does it need a skill or a rule?

Usually not. The server tells the agent when and how to use its tools, and so does each tool. If your agent still reaches for grep first, add one line to its `AGENTS.md`, `CLAUDE.md` or rules:

```text
To find or read code, call freecg_explore before grep or opening files.
```

The [freecg skill](../plugin/skills/freecg/SKILL.md) says the same in more words. Codex, Cursor, Gemini CLI, Mistral Vibe, OpenCode and Zed document `~/.agents/skills/` as a folder for skills, so one copy in `~/.agents/skills/freecg/` is meant to serve them all. The plugin already contains it.
