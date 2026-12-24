# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Rows [path, line, column, name, targets, note] from the trace that judge.sh writes.

python baseline/accuracy/bash/calls.py REPO NAME.trace OUT.jsonl

Bash says for each command in which function it ran, and from which line that function was
called. The name must stand on that line. For `run foo` in a Bats test it stands on the line
of the caller of `run`. A command that ran without a function is one of the system, if
NAME.commands has it.
Lines that did not run have no row.
"""
import collections, functools, json, os, re, subprocess, sys

repo, trace, out = sys.argv[1:]
WORK = "/work/" + os.path.basename(trace)[:-len(".trace")] + "/"
commands = set(open(trace[:-len("trace")] + "commands", encoding="utf-8").read().split("\n"))
files = set(subprocess.run(["git", "-C", repo, "ls-files"], capture_output=True, text=True, encoding="utf-8").stdout.split("\n")) - {""}


@functools.cache
def lines(path):
    with open(os.path.join(repo, path), encoding="utf-8", errors="replace") as f:
        return f.read().split("\n")


@functools.cache
def real(test, cwd, source):
    """The path in the project."""
    if re.search(r"/bats[-.].*\.src$", source) or re.search(r"/bats-run-[^/]+/.*\.src$", source):
        source = test
    whole = os.path.normpath(os.path.join(cwd or "/", source)).replace("\\", "/")
    if whole.startswith(WORK):
        return whole[len(WORK):] if whole[len(WORK):] in files else None
    # Tests can run a copy of the project in another folder.
    parts = whole.split("/")
    tails = ("/".join(parts[n:]) for n in range(1, len(parts) - 1))
    return next((tail for tail in tails if tail in files), None)


@functools.cache
def spot(path, line, name):
    """Where a name stands on a line, or on a line of the same command."""
    word = re.compile(r"(?<![\w$./-])%s(?![\w/-])" % re.escape(name))
    for at in [line] + [line + d for n in range(1, 4) for d in (n, -n)]:
        if 0 < at <= len(lines(path)):
            row = lines(path)[at - 1]
            found = word.search("" if row.lstrip().startswith("#") else row)
            if found and not declares(row, name) and (at == line or row.rstrip().endswith("\\") or lines(path)[at - 2].rstrip().endswith("\\") or at < line):
                return at, found.start()


def declares(row, name):
    return re.match(r"\s*(function\s+%s\s*(\(\s*\))?|%s\s*\(\s*\))\s*(\{|\(|#|$)" % (re.escape(name), re.escape(name)), row)


@functools.cache
def declared(path, line, name):
    rows = lines(path)
    for at in range(min(line, len(rows)), 0, -1):
        if re.search(r"(^|[;{&|\s])(function\s+%s\b|%s\s*\(\s*\))" % (re.escape(name), re.escape(name)), rows[at - 1]):
            return at


rows, ran = collections.defaultdict(set), set()
with open(trace, encoding="utf-8", errors="replace") as f:
    for entry in f:
        test, cwd, *parts, word = entry.rstrip("\n").split("\x01")[1:]
        stack = [(parts[i], int(parts[i + 1] or 0), parts[i + 2] if i + 2 < len(parts) else "") for i in range(0, 12, 3)]
        here = real(test, cwd, stack[0][0]) if stack[0][0] else None
        if here:
            ran.add(here)
            word = word.strip("'\"")
            place = re.fullmatch(r"[\w:.+-]+", word) and spot(here, stack[0][1], word)
            if place:
                rows[here, *place, word]
        name = stack[0][2]
        if name in ("", "main"):
            continue
        if name == "source":
            # The name of the file stands where the call was written, also for `load helper`.
            stem = here and os.path.splitext(os.path.basename(here))[0]
            for source, line, _ in stack[1:] if here else ():
                caller = real(test, cwd, source) if source else None
                rows_of = lines(caller) if caller else []
                found = 0 < line <= len(rows_of) and re.search(r"(?<![\w-])%s(?![\w-])" % re.escape(stem), rows_of[line - 1])
                if found:
                    rows[caller, line, found.start(), os.path.basename(here)].add((here, 1, "include"))
                    break
            continue
        target = here and declared(here, stack[0][1], name)
        for source, line, _ in stack[1:]:
            caller = real(test, cwd, source) if source else None
            place = caller and spot(caller, line, name)
            if place:
                rows[caller, *place, name].add((here, target, "") if target else ("", 0, "silent"))
                break

with open(out, "w", encoding="utf-8", newline="\n") as f:
    for (path, line, column, name), targets in sorted(rows.items()):
        known = sorted(t[:2] for t in targets if t[0])
        note = "include" if any(t[2] == "include" for t in targets) else "silent" if not known and (targets or name not in commands) else ""
        f.write(json.dumps([path, line, column, name, known, note]) + "\n")
    for path in sorted(files):
        f.write(json.dumps([path]) + "\n")
total = sum(len(lines(p)) for p in files if re.search(r"\.(sh|bash|bats)$", p))
print(len(rows), "rows,", len(ran), "files ran")
