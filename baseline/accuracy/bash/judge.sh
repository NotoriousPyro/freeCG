#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# judge.sh NAME COMMAND GLOB... : run COMMAND on each test file, three at a time, and keep
# every different line of the trace. /src is the project and /judge this folder.
name=$1 command=$2; shift 2
cp -r /src "/work/$name"; cd "/work/$name" || exit 1
git config --global --add safe.directory '*'; git config --global user.email a@example.com; git config --global user.name a
# A mount from Windows makes every file executable.
git config core.fileMode true
git ls-files -z | xargs -0 chmod a-x; git ls-files -s | awk '$1 == "100755"' | cut -f2 | tr '\n' '\0' | xargs -0 -r chmod a+x
mkdir -p /trace
export BASH_ENV=/judge/trace.sh
printf '%s\n' "$@" | env -u BASH_ENV xargs -d '\n' -P 3 -I{} timeout 100 env BASH_ENV=/judge/trace.sh $command {} > /out/$name.tests 2>&1
unset BASH_ENV
# The command itself is cut to its first word, which can have quotes.
find /trace -type f -print0 | xargs -0 cat | LC_ALL=C awk -F'\001' '/^\++\001/ && NF > 14 { split($15, w, " "); sub(/^\++/, "+"); k = $0; k = substr(k, 1, length(k) - length($15)); if (!seen[k w[1]]++) print k w[1] }' > /out/$name.trace
# What a name means when no function has it.
compgen -bc | sort -u > /out/$name.commands
wc -l < /out/$name.trace
