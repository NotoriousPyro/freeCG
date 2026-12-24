---
name: freecg-setup
description: >-
  Install or check the local freeCG program that this plugin runs. Use when the
  freeCG MCP server fails to start, the `freecg` command is missing, or the user
  asks to set up freeCG.
license: MIT
---

# freeCG setup

freeCG is one program that runs on this machine. It needs Git, but no account, server or Node.js.

## Step 1: Check what is installed

```bash
git --version
freecg status
```

Run `freecg status` inside a Git repository. If it prints JSON, freeCG works: go to step 3, or to step 5 if the user only wants a check.

## Step 2: Install

Ask the user before downloading or installing anything.

1. Download the archive for this system from https://github.com/getfreecg/freeCG/releases/latest.
2. Check it against `SHA256SUMS` from the same release. Stop if it does not match.
3. Unpack it and put `freecg` in a directory on the user's PATH.

If there is no archive for this system, build it from a clone with stable Rust and a C/C++ toolchain:

```bash
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-cli
```

## Step 3: Ask how to use it

Ask the user which they want, and whether it is for all projects or only this one:

- **freeCG first**: "To find or read code, call freecg_explore before grep or opening files. Use text search for logs, data and anything that is not code."
- **As needed**: "Use freeCG for questions that span several files: how something works, who calls a symbol, what a change affects. If you know the file or the text to look for, read or grep directly. This replaces the freeCG server's advice to call it first."
- **No rule**: add nothing.

Add the chosen line to the instructions file that this agent reads, such as `AGENTS.md` or `CLAUDE.md`. Show the change before you save it. If a line about freeCG is already there, replace it instead of adding another.

## Step 4: Offer to index after Git operations

Ask the user which clones should index by themselves after a commit, pull or switch of branch, and offer the current one. It is optional and helps most in large repositories. For each clone that the user names, and no other, run in it:

```bash
freecg index
freecg hooks install
```

This adds a few lines to the Git hooks of that clone and covers all its worktrees. If it reports that another tool manages the hooks, or that a hook is no shell script, it has changed nothing: show the user the message and the line it prints. `freecg hooks remove` undoes it. It needs freeCG 1.2 or later.

## Step 5: Restart and verify

An agent that started before `freecg` was on PATH must be restarted. Then call `freecg_status`, which reports the index size and any files that could not be fully parsed.

## Moving from SpannerCG

`freecg migrate` prints a plan and changes nothing. `freecg migrate --write` creates `freecg.json` from `spannercg.json`. The old database and agent settings stay as they are.
