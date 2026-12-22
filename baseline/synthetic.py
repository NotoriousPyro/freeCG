# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Create a Git repository of generated TypeScript for benchmarks.

python baseline/synthetic.py OUT_DIR [--files 2000] [--functions 10] [--calls 5]

The same options always give the same files. A few files hold hubs, so one
call in five goes to a function with thousands of callers. The other calls go
to nearby files, which gives long call chains.
"""
import argparse, os, random, subprocess

args = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
args.add_argument("out", type=os.path.abspath)
args.add_argument("--files", type=int, default=2000)
args.add_argument("--functions", type=int, default=10)
args.add_argument("--calls", type=int, default=5)
args = args.parse_args()
os.makedirs(args.out)
rng = random.Random(2026)
place = lambda f: "src/d%02d/f%05d" % (f % 50, f)

for f in range(args.files):
    imports, body = {}, []
    for g in range(args.functions):
        lines = []
        for _ in range(args.calls):
            target = rng.randrange(5) if rng.random() < .2 else max(0, f - rng.randrange(1, 30))
            name = "work_%d_%d" % (target, rng.randrange(args.functions))
            if target != f:
                imports.setdefault(target, set()).add(name)
            lines.append("  total += %s(value + %d);" % (name, rng.randrange(100)))
        body.append("export function work_%d_%d(value: number): number {\n  let total = value;\n%s\n  return total;\n}\n" % (f, g, "\n".join(lines)))
    head = ["import { %s } from '../../%s';" % (", ".join(sorted(names)), place(t)) for t, names in sorted(imports.items())]
    path = os.path.join(args.out, place(f) + ".ts")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", newline="\n") as out:
        out.write("\n".join(head + [""] + body))
for command in (["init", "-q", "-b", "main"], ["config", "core.autocrlf", "false"], ["add", "."],
                ["-c", "user.name=bench", "-c", "user.email=bench@example.com", "commit", "-qm", "synthetic"]):
    subprocess.run(["git", *command], cwd=args.out, check=True)
