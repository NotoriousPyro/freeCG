# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Run test files of a Ruby project under trace.rb and collect the rows for audit.py.

python baseline/ruby-audit/oracle.py REPO OUT.json --ruby RUBY --work DIR [--jobs N] [--rspec FILE] [-I DIR]... TEST...

Tests can write files, so REPO should be a copy. Only code that ran is judged.
"""
import argparse, collections, concurrent.futures, glob, json, os, shutil, subprocess

a = argparse.ArgumentParser()
a.add_argument("repo"); a.add_argument("out"); a.add_argument("tests", nargs="+")
a.add_argument("--ruby", required=True); a.add_argument("--work", required=True)
a.add_argument("--jobs", type=int, default=6); a.add_argument("--timeout", type=int, default=90)
a.add_argument("--rspec"); a.add_argument("-I", action="append", default=[])
a = a.parse_args()
repo, work = os.path.abspath(a.repo), os.path.abspath(a.work)
shutil.rmtree(work, ignore_errors=True)
os.makedirs(work)
trace = os.path.join(os.path.dirname(os.path.abspath(__file__)), "trace.rb")
tests = sorted({f for t in a.tests for f in glob.glob(os.path.join(repo, t), recursive=True)})


def run(test):
    env = dict(os.environ, AUDIT_ROOT=repo, AUDIT_OUT=work, AUDIT_FILES=test)
    command = [a.ruby, "-W0", "-r", trace] + [x for i in a.I for x in ("-I", i)] + ([a.rspec] if a.rspec else []) + [test]
    try:
        r = subprocess.run(command, cwd=repo, env=env, capture_output=True, encoding="utf8", errors="replace", timeout=a.timeout, stdin=subprocess.DEVNULL)
        return test, r.returncode, (r.stdout + r.stderr)[-400:]
    except subprocess.TimeoutExpired:
        return test, "timeout", ""


with concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
    results = list(pool.map(run, tests))
for test, code, text in results:
    if code:
        print("exit", code, os.path.relpath(test, repo), ascii(text[-250:]))
calls, consts, above = collections.defaultdict(list), {}, collections.defaultdict(list)
for part in glob.glob(os.path.join(work, "*.jsonl")):
    for line in open(part, encoding="utf8"):
        row = json.loads(line)
        if row[0] == "const":
            old = consts.setdefault((row[1], row[2], row[3]), [])
            old += [t for t in row[4] if t not in old]
            continue
        kind, file, at, name, target = row[:5]
        # Any declaration of a class that is open in several places will do.
        target = target if kind == "new" else [target or [None, None, name]]
        key = file, at, kind, name
        if target not in calls[key]:
            calls[key].append(target)
        above[key] += [t for t in (row[5] if len(row) > 5 and row[5] else []) if t not in above[key]]
json.dump({"calls": [[*k, v, above[k]] for k, v in sorted(calls.items())],
           "consts": [[f, at, "class", name, [v], []] for (f, at, name), v in sorted(consts.items())]}, open(a.out, "w"))
print(len(tests), "test files", len(calls), "call lines", len(consts), "constants")
