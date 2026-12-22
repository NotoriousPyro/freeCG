# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Install the published plugin for Claude Code and Codex in private homes.

python baseline/drills/plugin.py --work EMPTY --out REPORT.json

Nobody signs in and no model runs. The settings of this account are not used.
The work directory is emptied first.
"""
import argparse, os, pathlib, shutil

from common import Report, call, fresh, private_env

parser = argparse.ArgumentParser()
parser.add_argument("--work", required=True, type=pathlib.Path)
parser.add_argument("--out", required=True, type=pathlib.Path)
a = parser.parse_args()
work = fresh(a.work)
report = Report(a.out, [(work, "WORK"), (pathlib.Path.home(), "HOME")])


def install(program, *commands):
    exe = shutil.which(program)
    if not exe:
        report.note(program, outcome="not installed here")
        return
    home = fresh(work / program)
    env = private_env(home, os.environ["PATH"])
    env.update(CLAUDE_CONFIG_DIR=str(home), CODEX_HOME=str(home))
    for command in commands:
        done = call([exe, *command.split()], env=env, cwd=work, timeout=180, stdin=-3)
        assert done.returncode == 0, (program, command, done.stderr[-500:])
        listed = "freecg" in done.stdout
        if command == "--version":
            report.note(program, version=done.stdout.strip())
            continue
        report.note(f"{program} {command}", freecg_listed=listed)
        assert listed or "list" not in command, done.stdout


report.together({
    "plugin for Claude Code": lambda: install("claude", "--version", "plugin marketplace add NotoriousPyro/freeCG",
                                              "plugin install freecg@freecg", "plugin marketplace list", "plugin list"),
    "plugin for Codex": lambda: install("codex", "--version", "plugin marketplace add NotoriousPyro/freeCG",
                                        "plugin add freecg@freecg", "plugin marketplace list", "plugin list"),
})
report.finish()
