#!/bin/bash
# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# urchin.sh TEST : run one test of a project that has the layout of Urchin, where each test is
# a script and `setup` and `setup_dir` prepare the folder around it. It runs in a copy of the
# project, so that several tests can run at once and nothing needs a teardown.
home=/copy/$$/$(basename "$PWD")
mkdir -p "/copy/$$" && cp -r "$PWD" "$home" && cd "$home" || exit 1
(
  export NVM_DIR=$home
  IFS=/ read -ra folders <<< "$(dirname "$1")"
  for folder in "${folders[@]}"; do
    cd "$folder" || exit 1
    [ -f setup_dir ] && . ./setup_dir
    [ -f setup ] && . ./setup
    set +e
  done
  bash "./$(basename "$1")"
) > /dev/null 2>&1 < /dev/null && echo "ok $1" || echo "not ok $1"
rm -rf "/copy/$$"
