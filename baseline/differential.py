# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.
"""Random edits on real repositories, each compared with a fresh index.

    cargo build --release -p freecg-overlay --all-features --example differential
    python baseline/differential.py EXE SCRATCH --steps 150 --jobs 6 REPO...

EXE is that example and each REPO a local Git repository, which is cloned into
SCRATCH and not changed. A run is given by its seed, printed with the result."""
import argparse, concurrent.futures, os, pathlib, shutil, stat, subprocess, sys, time

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
parser.add_argument("exe", type=pathlib.Path)
parser.add_argument("scratch", type=pathlib.Path)
parser.add_argument("repos", nargs="+", type=pathlib.Path)
parser.add_argument("--steps", type=int, default=150)
parser.add_argument("--jobs", type=int, default=6)
parser.add_argument("--seed", type=int, default=1, help="of the first repository, then one more for each")
parser.add_argument("--files", help="link projects of at least so many files in part")
options = parser.parse_args()


def remove(path):
    def writable(function, name, _):
        os.chmod(name, stat.S_IWRITE)
        function(name)

    if path.exists():
        shutil.rmtree(path, onerror=writable)


def run(job):
    seed, source = job
    work = options.scratch.resolve() / f"differential-{seed}-{source.name}"
    remove(work)
    work.mkdir(parents=True)
    clone = ["git", "-c", "core.autocrlf=false", "-c", "advice.detachedHead=false", "clone", "-q", "--no-hardlinks"]
    subprocess.run([*clone, str(source.resolve()), str(work / "repo")], check=True)
    began = time.time()
    command = [str(options.exe.resolve()), str(work / "repo"), str(work / "work"), str(seed), str(options.steps)]
    command += [options.files] if options.files else []
    result = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    ok = result.returncode == 0
    if ok:
        remove(work)
    lines = (result.stdout + result.stderr).strip() or f"exit {result.returncode}"
    print(f"{source.name} ({time.time() - began:.0f} s): {lines}", flush=True)
    return ok


with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
    passed = list(pool.map(run, enumerate(options.repos, options.seed)))
print(f"{sum(passed)} of {len(passed)} repositories equal, {options.steps} steps each")
sys.exit(not all(passed))
