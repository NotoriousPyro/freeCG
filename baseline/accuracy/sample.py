# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Draw links that score.py --judged wrote and show them with their source, to check by hand.

python baseline/accuracy/sample.py REPO=JUDGED... --tool TOOL --state wrong|missed [--count 15] [--seed 1]

The sample is drawn over all projects given. For every link it prints the line of the
use, then the line of the target, then what the compiler says there.
"""
import argparse, json, os, random, re, sys

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("projects", nargs="+")
parser.add_argument("--tool", required=True)
parser.add_argument("--state", required=True, choices=["wrong", "missed"])
parser.add_argument("--count", type=int, default=15)
parser.add_argument("--seed", type=int, default=1)
args = parser.parse_args()
sys.stdout.reconfigure(encoding="utf-8")


def line(repo, file, number):
    try:
        with open(os.path.join(repo, file), encoding="utf-8", errors="replace") as f:
            return f.read().split("\n")[number - 1].strip()[:110]
    except (OSError, IndexError):
        return "?"


rows = []
for project in args.projects:
    repo, judged = project.split("=", 1)
    with open(judged, encoding="utf-8") as f:
        rows += [(repo, *row) for row in map(json.loads, f) if row[:2] == [args.tool, args.state]]
picked = random.Random(args.seed).sample(rows, min(args.count, len(rows)))
print("## %s %s: %d of %d" % (args.tool, args.state, len(picked), len(rows)))
for number, (repo, _, _, file, at, what, why) in enumerate(picked, 1):
    print("%d. %s/%s:%d  %s" % (number, os.path.basename(repo), file, at, line(repo, file, at)))
    if args.state == "wrong":
        place = re.search(r"\S+ .*? (.*)$", what)[1]
        print("   -> %s  | %s" % (what, line(repo, place.rsplit(":", 1)[0], int(place.rsplit(":", 1)[1]))))
        print("   compiler: %s" % "; ".join(why)[:150])
    else:
        places = [re.match(r"(\w+) (.*):(\d+)$", w) for w in why]
        print("   misses %s -> %s" % (what, "; ".join("%s %s:%s | %s" % (*m.groups(), line(repo, m[2], int(m[3]))) if m else w for m, w in zip(places, why))))
