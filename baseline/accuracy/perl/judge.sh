#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.
#
# judge.sh NAME TEST... : in a container, load each module and run the tests of /src.
# With BUILD=1 the project is built first, and what runs from blib counts as its source.
# The rows go to /out/NAME.tsv, the results of the tests to /out/NAME.tests.
name=$1; shift
cp -r /src /work; cd /work || exit 1
if [ -n "$BUILD" ]; then perl Makefile.PL && make; fi > /dev/null 2>&1 < /dev/null
mkdir -p /tmp/rows; chmod 777 /tmp/rows
export JUDGE_OUT=/tmp/rows PERL5OPT=-MJudge PERL_HASH_SEED=1
JOBS=${JOBS:-4}
load() {
    case $1 in
        *.pm) timeout 60 perl -I. -Ilib -It/lib -e 'require "./$ARGV[0]"' "$1";;
        *) timeout 60 perl -I. -Ilib -It/lib -c "$1";;
    esac > /dev/null 2>&1 < /dev/null || echo "$1"
}
export -f load
git ls-files -z -- '*.pm' '*.pl' '*.t' | xargs -0 -P "$JOBS" -I{} bash -c 'load "$1"' _ {} > "/out/$name.unloaded"
timeout "${LIMIT:-900}" prove -j "$JOBS" -I. -Ilib -It/lib "$@" > "/out/$name.tests" 2>&1 < /dev/null
cat /tmp/rows/*.tsv | sed -E 's#blib/(lib/)#\1#g; s#blib/script/##g' | sort -u > "/out/$name.tsv"
ls /tmp/rows | wc -l
tail -3 "/out/$name.tests"
