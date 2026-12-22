# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Write what PHPStan resolves in a PHP project, for audit.py.

python baseline/php-audit/oracle.py REPO OUT.json --php PHP --phpstan PHPSTAN.phar --work DIR [--vendor DIR]

--vendor names installed dependencies outside the project. Only the project is analysed.
"""
import argparse, collections, glob, json, os, shutil, subprocess

a = argparse.ArgumentParser()
a.add_argument("repo"); a.add_argument("out")
for name in ("--php", "--phpstan", "--work"):
    a.add_argument(name, required=True)
a.add_argument("--vendor")
a = a.parse_args()
repo, work = os.path.abspath(a.repo), os.path.abspath(a.work)
shutil.rmtree(work, ignore_errors=True)
os.makedirs(os.path.join(work, "out"))
files = subprocess.run(["git", "-C", repo, "ls-files", "*.php"], capture_output=True, text=True, check=True).stdout.split("\n")
files = [os.path.join(repo, f).replace("\\", "/") for f in files if f]
here = os.path.dirname(os.path.abspath(__file__)).replace("\\", "/")
quote = lambda p: json.dumps(p.replace("\\", "/"))
scan = [repo] + ([a.vendor] if a.vendor else [])
config = "\n".join(
    ["parameters:", "  customRulesetUsed: true", "  treatPhpDocTypesAsCertain: true", "  inferPrivatePropertyTypeFromConstructor: true", "  reportUnmatchedIgnoredErrors: false",
     "  phpVersion: 80300", f"  tmpDir: {quote(work + '/tmp')}", "  scanDirectories:"] + [f"    - {quote(os.path.abspath(p))}" for p in scan]
    + ["  paths:"] + [f"    - {quote(f)}" for f in files]
    + ["services:", "  -", "    class: FreecgAudit\\Oracle", "    tags: [phpstan.rules.rule]", ""])
open(os.path.join(work, "phpstan.neon"), "w", encoding="utf8").write(config)
env = dict(os.environ, AUDIT_OUT=os.path.join(work, "out"))
run = subprocess.run([a.php, "-d", "memory_limit=4G", a.phpstan, "analyse", "-c", os.path.join(work, "phpstan.neon"), "-a", here + "/Oracle.php",
                      "--no-progress", "--error-format=raw", "--memory-limit=4G"], env=env, cwd=work, capture_output=True, encoding="utf8", errors="replace")
rows = collections.defaultdict(list)
root = repo.replace("\\", "/").lower() + "/"


def relative(path):
    path = path.replace("\\", "/")
    return path[len(root):] if path.lower().startswith(root) else None


for part in glob.glob(os.path.join(work, "out", "*.jsonl")):
    for line in open(part, encoding="utf8"):
        file, at, kind, name, targets = json.loads(line)
        file = relative(file)
        if file is None:
            continue
        # A trait is analysed once for each class that uses it.
        targets = targets and [[relative(t[0]) if t[0] else None, t[1], t[2]] for t in targets]
        if targets not in rows[file, at, kind, name]:
            rows[file, at, kind, name].append(targets)
json.dump({"files": len(files), "sites": [[*key, value] for key, value in sorted(rows.items())]}, open(a.out, "w"))
print(len(files), "files", len(rows), "sites", "exit", run.returncode)
print(ascii((run.stdout + run.stderr)[-1500:]))
