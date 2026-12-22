# freeCG plugin

**A local code graph for your AI coding agent.**

This plugin connects Antigravity, Claude Code, Codex, Gemini CLI or any [Agent Plugins](https://agent-plugins.org) client to [freeCG](../README.md) over MCP. Ask how a feature works, trace call paths, or check what a change affects. The index stays on your machine.

## What's included

- **MCP server (`freecg`):** runs `freecg mcp`. See [the tools](../rust/cli/README.md#use-it-from-an-agent).
- **Skills:** `freecg` tells the agent when to use the graph. `freecg-setup` installs or checks the program.
- **Context:** short guidance in `rules/AGENTS.md` for Antigravity and `FREECG.md` for Gemini CLI.

## Before you start

The plugin does not contain the program. [Install `freecg`](../rust/cli/README.md#install) and put it on your PATH. It needs Git, but no account, server or Node.js. This is beta software.

## Install

Claude Code:

```bash
claude plugin marketplace add NotoriousPyro/freeCG
claude plugin install freecg@freecg
```

Codex:

```bash
codex plugin marketplace add NotoriousPyro/freeCG
codex plugin add freecg@freecg
```

Antigravity:

```bash
agy plugin install https://github.com/NotoriousPyro/freeCG/plugin
```

To avoid first-use approval prompts in Claude Code, allow `mcp__plugin_freecg_freecg__*` in your settings.

## Origin and licence

freeCG and this plugin are derived from [SpannerCG](https://github.com/cloudspannerecosystem/spannercg). [MIT License](LICENSE).
