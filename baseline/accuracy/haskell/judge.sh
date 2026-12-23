#!/bin/sh
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# Runs in the official Haskell image. /src/NAME are the checkouts (read only), /judge this
# folder and /out the folder for NAME.tsv. README.md has the whole command.
set -e
mkdir -p /tmp/dump && cp /judge/Dump.hs /tmp/dump && cd /tmp/dump
ghc -v0 -O0 -package ghc -package containers Dump.hs -o /tmp/dump/dump
cabal update >/dev/null
git config --global --add safe.directory '*'
for name in "$@"; do
  echo "== $name"
  cp -r "/src/$name" "/w-$name" && cd "/w-$name"
  cabal build all --enable-tests -j2 -O0 --keep-going --ghc-options=-fwrite-ide-info > "/out/$name.log" 2>&1 || echo "$name has targets that do not build"
  find dist-newstyle -name '*.hie' | sort > /tmp/hie.txt
  xargs /tmp/dump/dump "/out/$name.tsv" < /tmp/hie.txt
  wc -l /tmp/hie.txt "/out/$name.tsv"
done
