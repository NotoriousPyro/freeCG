# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Collect questions from public issues and the pull requests that fixed them.

python collect.py list WORK OWNER/NAME...        merged pull requests that close one issue
python collect.py patches WORK OWNER/NAME N      choose the N latest usable ones, pin a commit
python collect.py show WORK OWNER/NAME [PULL]... print issue and diff, to read and judge
python collect.py build WORK CHOICES             check the chosen questions and write the JSON files

Needs `gh` with a login. It only reads. WORK keeps every answer of GitHub.
CHOICES has a line "@ OWNER/NAME SPLIT LANGUAGES" for each repository, then lines
of pull request, class (p, m or n) and question. Without a question the title is it.
"""
import base64, collections, concurrent.futures, json, os, re, subprocess, sys

HERE = os.path.dirname(os.path.abspath(__file__))
CODE = set("ts tsx js jsx mjs cjs mts cts vue svelte py pyi java go rs c h cc cpp cxx hpp hh inl mm cs rb rake php kt kts swift scala lua".split())
SKIP = re.compile(r"(?i)(^|/)(\w*[-_.]?tests?([-_.]\w+)?|testing|test\w*fixtures|specs?|__tests__|testdata|testlib|fixtures?|e2e|bench\w*|examples?|samples?|docs?|documentation|playground|vendor|deps|third_?party|node_modules|dist|generated|changelog\w*|\w+\.tests?(\.\w+)*)/"
                  r"|(_test|\.test|\.spec|_spec|\.gen|\.generated|\.pb|\.g|\.designer|\.d)\.\w+$|(^|/)(test_|conftest|testgroups\.)[^/]*$")
CASED = re.compile(r"(Tests?|Spec|TestCase|IT)\.\w+$|(^|/)\w*Tests?/")
SEARCH = """query($q: String!, $after: String) { search(query: $q, type: ISSUE, first: 25, after: $after) {
 pageInfo { hasNextPage endCursor } nodes { ... on PullRequest { number title url mergedAt baseRefName
 repository { defaultBranchRef { name } } mergeCommit { oid parents(first: 2) { nodes { oid } } }
 closingIssuesReferences(first: 2) { totalCount nodes { number title body url repository { nameWithOwner } } }
 files(first: 50) { totalCount nodes { path additions deletions changeType } } } } } }"""


def gh(*command):
    for _ in range(3):
        done = subprocess.run(["gh", "api", *command], capture_output=True)
        if done.returncode == 0:
            return json.loads(done.stdout)
    sys.exit(done.stderr.decode())


def is_source(path):
    return path.rsplit(".", 1)[-1] in CODE and not SKIP.search(path) and not CASED.search(path)


def stored(work, repo, kind):
    return os.path.join(work, "%s.%s.json" % (repo.replace("/", "__"), kind))


def load(work, repo, kind):
    return json.load(open(stored(work, repo, kind), encoding="utf8"))


def save(work, repo, kind, value):
    json.dump(value, open(stored(work, repo, kind), "w", encoding="utf8"), indent=1)


def usable(pull):
    issues, files = pull["closingIssuesReferences"], pull["files"]
    if issues["totalCount"] != 1 or files["totalCount"] > 50 or not pull["mergeCommit"]:
        return False
    if pull["baseRefName"] != pull["repository"]["defaultBranchRef"]["name"]:
        return False
    issue = issues["nodes"][0]
    if not issue or issue["repository"]["nameWithOwner"].lower() != "/".join(pull["url"].split("/")[3:5]).lower():
        return False
    source = [f for f in files["nodes"] if is_source(f["path"])]
    if not 1 <= len(source) <= 4 or sum(f["additions"] + f["deletions"] for f in source) > 200:
        return False
    if all(f["changeType"] == "ADDED" for f in source):
        return False
    return not any(f["path"].rsplit("/", 1)[-1].lower() in (issue["title"] + " " + (issue["body"] or "")).lower() for f in source)


def list_pulls(work, repo, pages=16):
    found, after = [], None
    for _ in range(pages):
        page = gh("graphql", "-f", "query=" + SEARCH, "-f", "q=repo:%s is:pr is:merged linked:issue sort:created-desc" % repo,
                  *(["-f", "after=" + after] if after else []))["data"]["search"]
        found += [n for n in page["nodes"] if n]
        after = page["pageInfo"]["endCursor"]
        if not page["pageInfo"]["hasNextPage"] or sum(map(usable, found)) >= 45:
            break
    save(work, repo, "pulls", found)
    good = [p for p in found if usable(p)]
    print("%-34s %4d pulls %3d usable, oldest %s" % (repo, len(found), len(good), min([p["mergedAt"] for p in good], default="")[:10]))


def lines_of(patch, sign):
    """Changed or kept lines of a patch that say something."""
    return [t for t in (l[1:].strip() for l in patch.split("\n") if l[:1] in sign) if len(t) > 8]


def content(repo, path, commit, cache={}):
    key = repo, path, commit
    if key not in cache:
        done = subprocess.run(["gh", "api", "repos/%s/contents/%s?ref=%s" % (repo, path.replace("#", "%23").replace(" ", "%20"), commit)], capture_output=True)
        cache[key] = base64.b64decode(json.loads(done.stdout)["content"]).decode("utf8", "replace") if done.returncode == 0 else None
    return cache[key]


def check(repo, pull, commit):
    """Why a question cannot be asked at this commit, or None."""
    for f in pull["source"]:
        text = content(repo, f["path"], commit)
        if text is None:
            return "%s is not there" % f["path"]
        present = {l.strip() for l in text.split("\n")}
        kept, added = lines_of(f["patch"], " -"), lines_of(f["patch"], "+")
        added = [l for l in added if l not in kept]
        if kept and sum(l in present for l in kept) < .7 * len(kept):
            return "%s differs too much" % f["path"]
        if added and sum(l in present for l in added) > .5 * len(added):
            return "%s has the fix" % f["path"]


def patches(work, repo, count):
    chosen = sorted((p for p in load(work, repo, "pulls") if usable(p)), key=lambda p: p["mergedAt"])[-count:]
    commit = chosen[0]["mergeCommit"]["parents"]["nodes"][0]["oid"]

    def judge(pull):
        files = gh("repos/%s/pulls/%d/files?per_page=100" % (repo, pull["number"]))
        names = {f["path"] for f in pull["files"]["nodes"] if is_source(f["path"]) and f["changeType"] not in ("ADDED", "RENAMED")}
        pull["source"] = [dict(path=f["filename"], patch=f.get("patch", "")) for f in files if f["filename"] in names]
        why = check(repo, pull, commit) if pull["source"] else "no source"
        if not why:
            ahead = gh("repos/%s/compare/%s...%s?per_page=1" % (repo, commit, pull["mergeCommit"]["oid"]))
            why = None if ahead["status"] == "ahead" else "not after the pin"
        return why

    # A few calls at a time, to stay below the limits of GitHub.
    with concurrent.futures.ThreadPoolExecutor(6) as pool:
        reasons = list(pool.map(judge, chosen))
    kept = [p for p, why in zip(chosen, reasons) if not why]
    for pull, why in zip(chosen, reasons):
        if why:
            print("  drop", pull["number"], why)
    save(work, repo, "kept", dict(commit=commit, pulls=kept))
    print("%s %d of %d at %s" % (repo, len(kept), len(chosen), commit))


def show(work, repo, *numbers, limit=900):
    for pull in filter(usable, load(work, repo, "kept")["pulls"]):
        if numbers and str(pull["number"]) not in numbers:
            continue
        issue = pull["closingIssuesReferences"]["nodes"][0]
        body = re.sub(r"(?s)<!--.*?-->|```.*?(```|$)|https?://\S+", " ", issue["body"] or "")
        print("=== %d <- #%d %s\n%s" % (pull["number"], issue["number"], issue["title"], re.sub(r"\s+", " ", body)[:450]))
        for f in pull["source"]:
            shown = "\n".join(l[:120] for l in f["patch"].split("\n") if l[:1] in "+-@" and l[1:].strip())
            print("--", f["path"], "\n" + shown[:limit // len(pull["source"])] + (" [cut]" if len(shown) > limit // len(pull["source"]) else ""))


def build(work, choices):
    groups, bad = [], 0
    for line in open(choices, encoding="utf8"):
        if line[0] == "@":
            groups.append((*line.split()[1:], []))
        elif line.strip():
            groups[-1][3].append(line.strip().split(" ", 2))
    words = lambda text: set(re.findall(r"\w+", text.lower()))
    for repo, split, languages, rows in groups:
        kept = load(work, repo, "kept")
        pulls, name, questions = {p["number"]: p for p in kept["pulls"]}, repo.split("/")[1].lower(), []
        for number, kind, *question in rows:
            pull = pulls[int(number)]
            issue = pull["closingIssuesReferences"]["nodes"][0]
            question = question[0] if question else issue["title"].strip()
            expected = sorted(f["path"] for f in pull["source"] if is_source(f["path"]))
            extra = words(question) - words(issue["title"] + " " + (issue["body"] or ""))
            named = [p for p in expected if p.rsplit("/", 1)[-1].lower() in question.lower()]
            if extra or named or not expected or not usable(pull) or len(question) >= 400 or re.search("[\u2013\u2014]", question):
                bad += 1
                print("BAD", repo, number, extra, named, len(question), question)
            questions.append(dict(id="%s-%02d" % (name, len(questions) + 1), style=dict(p="plain", m="mixed", n="names")[kind],
                                  question=question, expected=expected, issue=issue["url"], pull=pull["url"]))
        out = dict(repository=name, url="https://github.com/" + repo, commit=kept["commit"], languages=languages.split(","), split=split, questions=questions)
        with open(os.path.join(HERE, name + ".json"), "w", encoding="utf8", newline="\n") as f:
            f.write(json.dumps(out, indent=1, ensure_ascii=False) + "\n")
        print("%-28s %-9s %-16s %3d %s" % (name, split, languages, len(questions), dict(collections.Counter(q["style"] for q in questions))))
    print("%d questions, %d bad" % (sum(len(g[3]) for g in groups), bad))


if __name__ == "__main__":
    step, work, *rest = sys.argv[1:]
    sys.stdout.reconfigure(encoding="utf8")
    if step == "list":
        with concurrent.futures.ThreadPoolExecutor(6) as pool:
            list(pool.map(lambda repo: list_pulls(work, repo), rest))
    elif step == "patches":
        patches(work, rest[0], int(rest[1]))
    elif step == "show":
        show(work, *rest)
    elif step == "build":
        build(work, rest[0])
