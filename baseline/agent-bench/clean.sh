#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# clean.sh CONFIG RULES COMMAND...: run Codex or Vibe under Linux without the rules, settings,
# plugins and other projects of the user. They are hidden from this process only and the
# login stays. CONFIG takes the place of ~/.vibe/config.toml, and RULES that of AGENTS.md in the
# folder of the agent. Both can be /dev/null.
if [ -z "$FREECG_BENCH_INSIDE" ]; then
  FREECG_BENCH_INSIDE=1 exec unshare --map-current-user --keep-caps -m bash "$0" "$@"
fi
set -e
unset FREECG_BENCH_INSIDE
config=$1 rules=$2; shift 2
for folder in ~/src ~/.agents ~/.codex/plugins ~/.vibe/plugin-data; do
  [ -d "$folder" ] && mount -t tmpfs none "$folder"
done
for file in ~/.vibe/hooks.toml ~/.codex/config.toml; do
  [ -e "$file" ] && mount --bind /dev/null "$(readlink -f "$file")"
done
[ -e ~/.vibe/config.toml ] && mount --bind "$config" "$(readlink -f ~/.vibe/config.toml)"
for file in ~/.vibe/AGENTS.md ~/.codex/AGENTS.md; do
  [ -L "$file" ] || [ -e "$file" ] || { echo "$file must exist, it can be empty" >&2; exit 1; }
  target=$(readlink -m "$file")
  case $target in
    # A link into a folder that is hidden now.
    ~/.agents/*|~/src/*) cat "$rules" > "$target" ;;
    *) mount --bind "$rules" "$target" ;;
  esac
  cmp -s "$file" "$rules" || [ ! -s "$file" ] || { echo "$file is not hidden" >&2; exit 1; }
done
exec setpriv --ambient-caps -all --inh-caps -all "$@"
