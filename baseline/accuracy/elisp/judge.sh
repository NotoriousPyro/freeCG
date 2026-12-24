#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# judge.sh NAME: ask Emacs about all files of /src/NAME and write /out/NAME.jsonl.
# judge.sh --libraries: compile the libraries of /deps, one folder for each, into /out.
# The project itself is never compiled, so that Emacs reads its source.
export HOME=/tmp
if [ "$1" = --libraries ]; then
    cp -r /deps/. /out; cd /out || exit 1
    paths=(); for dir in */ */lisp/; do [ -d "$dir" ] && paths+=(-L "/out/$dir"); done
    emacs --batch -Q "${paths[@]}" --eval '(setq byte-compile-warnings nil)' -f batch-byte-compile \
        $(find . -maxdepth 3 -name '*.el' ! -path '*/test*' ! -name '*test*' ! -name '.*') > /out/log.txt 2>&1
    exit 0
fi
name=$1
cp -r "/src/$name" /tmp/project
rm -rf /tmp/project/.git
cd /tmp/project || exit 1
paths=(); for dir in $(find "$PWD" -name '*.el' -printf '%h\n' | sort -u) /deps/*/ /deps/*/lisp/; do
    [ -d "$dir" ] && [ "$dir" != "/deps/$name/" ] && paths+=(-L "$dir"); done
mkdir -p /tmp/rows
find . -name '*.el' ! -name '.*' ! -name '*-pkg.el' ! -name '*-autoloads.el' -printf '%P\n' | sort |
    xargs -P 4 -I{} sh -c 'file=$1; shift; timeout 100 emacs --batch -Q "$@" -l /judge/judge.el -f judge-main /tmp/project "$file" "/tmp/rows/$(echo "$file" | tr / +)" 2>&1 | tail -3' - {} "${paths[@]}"
cat /tmp/rows/* > "/out/$name.jsonl"
