# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Make a large project from invented code, and measure or compare its index.

python baseline/large_project.py make DIR --files 5000 [--language typescript]
python baseline/large_project.py measure FREECG_EXE REPO CACHE [--limit 12]
python baseline/large_project.py compare CACHE_A CACHE_B

`make` writes many short files with statements and a few long ones that all
declare the same names, and commits them. `--edits` changes that many files
afterwards without a commit. One seed gives one project.

`measure` indexes with an empty cache and prints time, peak memory and disk use
as JSON. With `--phases` it lists the peak of each phase, which freeCG names on
standard error when FREECG_PHASES is set. It stops its own process if it takes
more than `--limit` GB.

`compare` compares all files, nodes, links and open references of the databases
in two caches, in a fixed order. Views with private edits are compared too.
"""
import argparse
import ctypes
import hashlib
import json
import os
import random
import re
import sqlite3
import subprocess
import sys
import threading
import time
from pathlib import Path

NOUNS = "graph node edge path tree list pair order sum bound step limit cover chain block frame".split()
VERBS = "add mul map fold join split merge shift scale close open lift".split()


def lean_long(rng, number, lines):
    """Every long file declares `step`, `bound` and so on, in its own words."""
    out = ["/-! Shared rules, part %d. -/" % number, "", "universe u v", ""]
    space = f"Base{number}"
    for name in ["step", "bound", "Rule", "cover"]:
        if name == "Rule":
            out += ["/-- What a rule needs. -/", "structure Rule (α : Type u) where",
                    "  first : α", "  second : α", "  size : Nat", ""]
        else:
            out += [f"def {name} (n : Nat) : Nat := n + {rng.randrange(99)}", ""]
    out += [f"namespace {space}", "", "variable {α : Type u} {β : Type v}", ""]
    known = ["step", "bound", "cover"]
    index = 0
    while len(out) < lines:
        name = f"{rng.choice(VERBS)}_{rng.choice(NOUNS)}_{index}"
        out += [f"/-- The {name.replace('_', ' ')} is the same on both sides. -/"] * (index % 3 == 0)
        if index % 4 == 0:
            out += [f"def {name} (a b : Nat) : Nat :=", f"  {rng.choice(known)} a + {rng.choice(known)} b", ""]
            known.append(name)
        else:
            use = [rng.choice(known[-40:]) for _ in range(4)]
            out += [f"theorem {name} (a b c : Nat) (h : a ≤ b) (r : Rule Nat) :",
                    f"    {use[0]} a c + r.size = {use[1]} a c + r.size := by",
                    f"  have h1 : {use[2]} a ≤ {use[2]} b := Nat.le_of_eq (by simp [{use[2]}, h])",
                    f"  simp only [{use[0]}, {use[1]}, {use[3]}] at h1 ⊢",
                    "  exact Nat.le_antisymm h1 (Nat.le_of_lt h)", ""]
        index += 1
    return "\n".join(out + [f"end {space}", ""])


def lean_short(rng, number, lines, longs, opens):
    bases = rng.sample(range(longs), min(2, longs))
    out = [f"import Project.Base.Part{b}" for b in bases]
    out += ["", f"/-! Statement {number}. -/", "", f"namespace Case{number}", ""]
    out += [f"open Base{b}" for b in bases] + [""]
    if opens:
        out += [f"open {' '.join(f'Library.Part{i}' for i in range(opens))}", ""]
    index = 0
    while len(out) < lines:
        verb, noun = rng.choice(VERBS), rng.choice(NOUNS)
        out += [f"theorem {verb}_{noun}_{index} (a b c : Nat) (f : Nat → Nat) (h : a ≤ b)",
                f"    (hf : ∀ x, f x ≤ step (bound x) + {rng.randrange(999)}) :",
                f"    f (a + c) ≤ step (bound (b + c)) + cover {rng.randrange(999)} := by",
                f"  intro x y hx",
                f"  have h{index} : step a ≤ bound b := le_trans (hf a) (Nat.add_le_add h (le_refl c))",
                f"  obtain ⟨m, hm⟩ := exists_{noun}_of_{verb} h{index} (f x)",
                f"  rw [step, bound, Nat.{verb}_comm, ← hm] at hx",
                f"  exact lt_of_lt_of_le hx (by simpa [cover, {noun}_{verb}] using hm)", ""]
        index += 1
    return "\n".join(out + [f"end Case{number}", ""])


def script_long(rng, number, lines):
    out = [f"/** Shared rules, part {number}. */", "export interface Rule { first: number; size(): number }"]
    for name in ["step", "bound", "cover"]:
        out.append(f"export function {name}(n: number): number {{ return n + {rng.randrange(99)}; }}")
    known = ["step", "bound", "cover"]
    index = 0
    while len(out) < lines:
        name = f"{rng.choice(VERBS)}{rng.choice(NOUNS).title()}{index}"
        use = [rng.choice(known[-40:]) for _ in range(3)]
        out += [f"/** The {name} of two numbers. */",
                f"export function {name}(a: number, b: number, rule: Rule): number {{",
                f"  const first = {use[0]}(a) + rule.size();",
                f"  if (first > {use[1]}(b)) {{", f"    return {use[2]}(first);", "  }",
                "  return first + rule.first;", "}", ""]
        index += 1
    return "\n".join(out + [""])


def script_short(rng, number, lines, longs):
    base = rng.randrange(longs)
    out = [f"import {{ step, bound, cover, Rule }} from '../base/part{base}';", "",
           f"export class Case{number} implements Rule {{", "  first = 0;",
           "  size(): number { return step(this.first); }"]
    index = 0
    while len(out) < lines:
        name = f"{rng.choice(VERBS)}{rng.choice(NOUNS).title()}{index}"
        out += [f"  {name}(items: Rule[], limit: number): number {{",
                "    let total = this.size();", "    for (const item of items) {",
                f"      total += bound(item.size()) + step(limit) + {rng.randrange(999)};", "    }",
                "    return cover(total);", "  }", ""]
        index += 1
    return "\n".join(out + ["}", ""])


def git(repo, *args):
    subprocess.run(["git", "-c", "core.autocrlf=false", "-c", "gc.auto=0", *args],
                   cwd=repo, check=True, stdout=subprocess.DEVNULL)


def make(args):
    root = Path(args.dir)
    root.mkdir(parents=True)
    longs = max(1, round(args.files * args.long_share))
    lean = args.language == "lean"
    written, size = [], 0
    for i in range(args.files):
        rng = random.Random(f"{args.seed}-{i}")
        if i < longs:
            text = (lean_long if lean else script_long)(rng, i, args.long_lines)
            path = f"Project/Base/Part{i}.lean" if lean else f"src/base/part{i}.ts"
        else:
            lines = rng.randrange(args.short_lines // 2, args.short_lines * 3 // 2)
            text = lean_short(rng, i, lines, longs, args.opens) if lean else script_short(rng, i, lines, longs)
            path = f"Project/Group{i // 1000}/Case{i}.lean" if lean else f"src/group{i // 1000}/case{i}.ts"
        path = root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        data = text.encode()
        path.write_bytes(data)
        written.append(path)
        size += len(data)
    git(root, "init", "-q")
    git(root, "add", "-A")
    git(root, "-c", "user.name=Example", "-c", "user.email=example@example.invalid", "commit", "-qm", "Example")
    # As in a clone. Git reads many single objects far slower.
    git(root, "repack", "-adq")
    comment = "\n-- edited\n" if lean else "\n// edited\n"
    for path in written[-args.edits:] if args.edits else []:
        with path.open("ab") as file:
            file.write(comment.encode())
    print(json.dumps({"files": args.files, "long": longs, "bytes": size, "edits": args.edits}))


class Counters(ctypes.Structure):
    _fields_ = [("cb", ctypes.c_uint32), ("faults", ctypes.c_uint32)] + [
        (name, ctypes.c_size_t) for name in
        "peak_set set peak_paged paged peak_nonpaged nonpaged commit peak_commit private".split()]


def memory(process):
    """Working set and private bytes. The second is 0 where it is not known."""
    if os.name == "nt":
        counters = Counters(cb=ctypes.sizeof(Counters))
        call = ctypes.WinDLL("kernel32").K32GetProcessMemoryInfo
        call.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
        call(int(process._handle), ctypes.byref(counters), counters.cb)
        return counters.set, counters.private
    try:
        text = Path(f"/proc/{process.pid}/status").read_text()
    except OSError:
        return 0, 0
    found = re.search(r"VmRSS:\s+(\d+)", text)
    return (int(found[1]) * 1024 if found else 0), 0


def folder(path):
    return sum(p.stat().st_size for p in Path(path).rglob("*") if p.is_file())


def measure(args):
    cache = Path(args.cache)
    if not args.warm:
        cache.mkdir()
    env = dict(os.environ, FREECG_PHASES="1") if args.phases else None
    start = time.perf_counter()
    process = subprocess.Popen([args.exe, "index", "--cache", str(cache), "--repo", args.repo],
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
    phases, errors = [["start", 0.0, 0]], []

    def listen():
        for line in process.stderr:
            if line.startswith("phase "):
                phases.append([line[6:].strip(), time.perf_counter() - start, 0])
            else:
                errors.append(line)

    # Read while it runs: a program waits when the pipe of its output is full.
    out = []
    listeners = [threading.Thread(target=listen),
                 threading.Thread(target=lambda: out.append(process.stdout.read()))]
    for listener in listeners:
        listener.start()
    peak, private, stopped = 0, 0, False
    while process.poll() is None:
        now, own = memory(process)
        peak, private = max(peak, now), max(private, own)
        phases[-1][2] = max(phases[-1][2], now)
        if max(now, own) > args.limit * 1e9:
            process.kill()
            stopped = True
        time.sleep(0.01)
    seconds = time.perf_counter() - start
    for listener in listeners:
        listener.join()
    print(json.dumps({"seconds": round(seconds, 2), "peak_gb": round(peak / 1e9, 3),
                      "private_gb": round(private / 1e9, 3), "disk_gb": round(folder(cache) / 1e9, 3),
                      "stopped": stopped, "code": process.returncode, "result": "".join(out).strip()[:400]}))
    if args.phases:
        for (name, begin, top), after in zip(phases, phases[1:] + [["", seconds, 0]]):
            print(f"{begin:8.2f} s {after[1] - begin:8.2f} s {top / 1e9:7.3f} GB  {name}")
    print("".join(errors), end="", file=sys.stderr)


TABLES = {
    "files": "SELECT path,content_hash,language,size,node_count,errors FROM files ORDER BY path",
    "nodes": "SELECT * FROM nodes ORDER BY rowid",
    "edges": "SELECT source,target,kind,metadata,line,col,provenance FROM edges ORDER BY 1,2,3,5,6,4,7",
    "open": "SELECT from_node_id,reference_name,reference_kind,line,col,candidates,file_path,language "
            "FROM unresolved_refs ORDER BY 1,2,3,4,5,6,7,8",
}


def digests(cache):
    found = {}
    local = Path(cache) / "freecg-local-v1"
    paths = [(f"base{i}", p) for i, p in enumerate(sorted(local.glob("freecg-v1-*/baseline.sqlite")))]
    paths += [(f"view{i}", p) for i, p in enumerate(sorted(local.glob("overlay-*.sqlite")))]
    for name, path in paths:
        db = sqlite3.connect(path.absolute().as_uri() + "?mode=ro", uri=True)
        view = {"delta": "SELECT id,slot,value FROM delta ORDER BY 1,2"}
        for table, sql in (TABLES if name.startswith("base") else view).items():
            digest, count = hashlib.sha256(), 0
            for row in db.execute(sql):
                digest.update(repr(row).encode("utf-8", "surrogatepass"))
                count += 1
            found[f"{name} {table}"] = (count, digest.hexdigest())
        db.close()
    return found


def compare(args):
    a, b = digests(args.a), digests(args.b)
    same = a == b and bool(a)
    counts = {name: count for name, (count, _) in a.items()}
    different = sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))
    print(json.dumps({"same": same, "rows": counts, "different": different}))
    sys.exit(not same)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    p = commands.add_parser("make")
    p.add_argument("dir")
    p.add_argument("--files", type=int, required=True)
    p.add_argument("--language", choices=["lean", "typescript"], default="lean")
    p.add_argument("--long-share", type=float, default=0.03)
    p.add_argument("--short-lines", type=int, default=120)
    p.add_argument("--long-lines", type=int, default=2500)
    p.add_argument("--opens", type=int, default=0, help="namespaces that each short Lean file opens too")
    p.add_argument("--edits", type=int, default=0)
    p.add_argument("--seed", type=int, default=37)
    p.set_defaults(run=make)
    p = commands.add_parser("measure")
    p.add_argument("exe")
    p.add_argument("repo")
    p.add_argument("cache")
    p.add_argument("--limit", type=float, default=12)
    p.add_argument("--phases", action="store_true")
    p.add_argument("--warm", action="store_true", help="use the cache as it is")
    p.set_defaults(run=measure)
    p = commands.add_parser("compare")
    p.add_argument("a")
    p.add_argument("b")
    p.set_defaults(run=compare)
    args = parser.parse_args()
    args.run(args)


if __name__ == "__main__":
    main()
