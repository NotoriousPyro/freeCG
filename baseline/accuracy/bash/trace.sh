# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# BASH_ENV of every Bash that the tests start. Bash writes each command that it runs to
# /trace, with the file, line and function of the four innermost calls.
if [ -d /trace ] && exec {JUDGE_FD}>>"/trace/$$.$RANDOM"; then
  BASH_XTRACEFD=$JUDGE_FD
  PS4=$'+\x01${BATS_TEST_FILENAME-}\x01${PWD-}\x01${BASH_SOURCE[0]-}\x01${LINENO-}\x01${FUNCNAME[0]-}\x01${BASH_SOURCE[1]-}\x01${BASH_LINENO[0]-}\x01${FUNCNAME[1]-}\x01${BASH_SOURCE[2]-}\x01${BASH_LINENO[1]-}\x01${FUNCNAME[2]-}\x01${BASH_SOURCE[3]-}\x01${BASH_LINENO[2]-}\x01'
  set -x
fi
