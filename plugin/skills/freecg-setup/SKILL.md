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

Run `freecg status` inside a Git repository. If it prints JSON, freeCG works: go to step 3.

## Step 2: Install

Ask the user before downloading or installing anything.

1. Download the archive for this system from https://github.com/NotoriousPyro/freeCG/releases. Betas are marked as pre-releases.
2. Check it against `SHA256SUMS` from the same release. Stop if it does not match.
3. Unpack it and put `freecg` in a directory on the user's PATH.

If there is no archive for this system, build it from a clone with stable Rust and a C/C++ toolchain:

```bash
cargo build --manifest-path rust/Cargo.toml --release --locked -p freecg-cli
```

## Step 3: Restart and verify

An agent that started before `freecg` was on PATH must be restarted. Then call `freecg_status`, which reports the index size and any files that could not be fully parsed.

## Moving from SpannerCG

`freecg migrate` prints a plan and changes nothing. `freecg migrate --write` creates `freecg.json` from `spannercg.json`. The old database and agent settings stay as they are.
