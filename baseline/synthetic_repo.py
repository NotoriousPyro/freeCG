# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Write a Git repository with many calls, for baseline/traversal_bench.py.

python baseline/synthetic_repo.py NEW_DIR [--files 2000] [--functions 20] [--calls 8]

Each function calls others by import. A tenth of the calls go to a few hubs, and
the rest mostly stay near. The same arguments give the same commit content.
"""
import argparse, os, random, subprocess

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("directory", type=os.path.abspath)
args.add_argument("--files", type=int, default=2000)
args.add_argument("--functions", type=int, default=20)
args.add_argument("--calls", type=int, default=8)
args = args.parse_args()
os.makedirs(args.directory)
picks = random.Random(6)
where = lambda n: "part%d/unit%d.ts" % (n // 50, n)

for n in range(args.files):
    wanted, bodies = {}, []
    for f in range(args.functions):
        calls = []
        for _ in range(args.calls):
            hub = picks.random() < .1
            to = picks.randrange(min(5, args.files)) if hub else max(0, min(args.files - 1, n + round(picks.gauss(0, 40))))
            name = "work%d_%d" % (to, picks.randrange(args.functions))
            if to != n:
                wanted.setdefault(to, set()).add(name)
            calls.append(name + "(x)")
        bodies.append("export function work%d_%d(x: number): number {\n  return %s;\n}\n" % (n, f, " + ".join(calls)))
    path = os.path.join(args.directory, where(n))
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", newline="\n") as out:
        for to, names in sorted(wanted.items()):
            out.write("import { %s } from '../%s';\n" % (", ".join(sorted(names)), where(to)[:-3]))
        out.write("\n" + "\n".join(bodies))
for command in (["init", "-q", "-b", "main"], ["add", "."],
                ["-c", "user.name=bench", "-c", "user.email=bench@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "synthetic"]):
    subprocess.run(["git", "-c", "core.autocrlf=false", *command], cwd=args.directory, check=True)
