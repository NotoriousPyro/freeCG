#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# gradle.sh PROJECT OUT [ARG...]: what Gradle says about a build, see judge.gradle. Runs in a
# container with a JDK and the project at /src (read only), with the Gradle of the project's
# wrapper. The build is configured, and no task but `help` runs.
set -e
here=$(cd "$(dirname "$0")" && pwd) work=/work/$1
export JUDGE_OUT=$2
shift 2
[ -d "$work" ] || git clone -q -c advice.detachedHead=false -c safe.directory='*' "/src/$(basename "$work")" "$work"
cd "$work"
[ -f gradlew ] || cp "$here/gradlew" . 2>/dev/null || true
rm -f "$JUDGE_OUT"
sh ./gradlew ${OFFLINE:+--offline} --no-daemon --no-configuration-cache --no-build-cache --no-parallel \
  -Dorg.gradle.configureondemand=false -I "$here/judge.gradle" "$@" help > /tmp/gradle.txt 2>&1 || { tail -40 /tmp/gradle.txt; exit 1; }
cut -d'"' -f2 "$JUDGE_OUT" | sort | uniq -c
