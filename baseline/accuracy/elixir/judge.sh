#!/bin/sh
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# Runs in the official Elixir image. /src is the checkout (read only), /judge this folder
# and /out the folder for NAME.jsonl. README.md has the whole command.
set -e
export MIX_ENV=test JUDGE_ROOT=/w JUDGE_OUT="/out/$1.jsonl" HOME=/tmp/home MIX_OS_DEPS_COMPILE_PARTITION_COUNT=3
mkdir -p "$HOME" && cp -r /src /w && cd /w
git config --global --add safe.directory '*'
rm -rf _build deps "$JUDGE_OUT"
mix local.hex --force >/dev/null && mix local.rebar --force >/dev/null
mix deps.get
mix deps.compile
elixir -r /judge/trace.exs -S mix compile --force --no-deps-check --tracer FreeCG.Judge
elixir -r /judge/trace.exs -S mix run --no-start --no-compile --no-deps-check -e 'FreeCG.Judge.Tests.compile()'
wc -l "$JUDGE_OUT"
