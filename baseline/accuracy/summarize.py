# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Collect the results of score.py in one summary and print the tables.

python baseline/accuracy/summarize.py PROJECTS.tsv RESULTS REPOS TIMES OUT.json

PROJECTS.tsv has a line `language name` per project, RESULTS has language-name.json from
`score.py --out`, REPOS the checkouts and TIMES a file per project with lines
`tool exit-code milliseconds database-bytes path`.
"""
import json, os, re, statistics, subprocess, sys

TOOLS = ("freecg", "spannercg", "codegraph")
VERSIONS = {"freecg": "commit 39fe8245", "spannercg": "0.1.19 as the TypeScript reference, src last changed in commit 4334a25", "codegraph": "1.6.7"}
SUMS = ("confirmed", "wrong", "wrong_overload", "wrong_override", "links", "links_found", "links_outside_imports", "links_found_outside_imports",
        "unjudged", "unjudged_file", "unjudged_line", "unjudged_name", "unjudged_module", "missed_no_node", "missed_file_not_indexed",
        "files_not_indexed", "synthesised_left_out", "own_import_nodes_left_out")
KEPT = ("correct", "found", "correct_exact_line", "found_exact_line", "confirmed", "wrong", "wrong_overload", "wrong_override", "links_found", "unjudged", "files_not_indexed", "missed_file_not_indexed")


def share(a, b):
    return round(100 * a / b, 2) if b else None


def total(results, tool):
    s = {k: sum(r[tool][k] for r in results) for k in SUMS}
    judged = s["confirmed"] + s["wrong"]
    weighted = lambda key, weight: round(sum((r[tool][key] or 0) * weight(r[tool]) for r in results) / max(1, sum(weight(r[tool]) for r in results)), 2)
    median = lambda key: round(statistics.median(r[tool][key] for r in results if r[tool][key] is not None), 2)
    return {
        "correct": share(s["confirmed"], judged), "found": share(s["links_found"], s["links"]),
        "correct_median": median("correct"), "found_median": median("found"),
        "correct_exact_line": weighted("correct_exact_line", lambda t: t["confirmed"] + t["wrong"]),
        "found_exact_line": weighted("found_exact_line", lambda t: t["links"]),
        "correct_with_overloads_and_overrides": share(s["confirmed"] + s["wrong_overload"] + s["wrong_override"], judged),
        "found_outside_imports": share(s["links_found_outside_imports"], s["links_outside_imports"]), **s}


def revision(repo, language, name):
    if os.path.isfile(os.path.join(repo, ".cargo_vcs_info.json")):
        return "crates.io " + name.rsplit("-", 1)[1]
    return subprocess.run(["git", "-C", repo, "log", "-1", "--format=%H"], capture_output=True, text=True, check=True).stdout.strip()


projects_file, results, repos, times, out = sys.argv[1:]
summary, by_language = {"tools": VERSIONS, "note": "found counts links to calls, types and files. Milliseconds are from one run on a busy machine.", "languages": {}, "projects": {}}, {}
for row in open(projects_file, encoding="utf-8"):
    language, name = row.split()[:2]
    with open(os.path.join(results, "%s-%s.json" % (language, name)), encoding="utf-8") as f:
        result = json.load(f)
    by_language.setdefault(language, []).append(result)
    project = summary["projects"]["%s/%s" % (language, name)] = {"revision": revision(os.path.join(repos, name), language, name), **{k: result[k] for k in ("files", "uses", "links")}}
    index = {r[0]: r for r in map(str.split, open(os.path.join(times, name), encoding="utf-8")) if r}
    for tool in TOOLS:
        project[tool] = {"index_ms": int(index[tool][2]), "database_bytes": int(index[tool][3]), **{k: result[tool][k] for k in KEPT if result[tool][k]}}
for language, group in by_language.items():
    summary["languages"][language] = {"projects": len(group), "files": sum(r["files"] for r in group), **{t: total(group, t) for t in TOOLS}}
with open(out, "w", encoding="utf-8", newline="\n") as f:
    # A line for each project and language.
    f.write(re.sub(r"\n {3,}| *\n {2}(?=})", " ", json.dumps(summary, indent=1)) + "\n")

for title, a, b in (("Pooled", "correct", "found"), ("Median project", "correct_median", "found_median"), ("Same line only", "correct_exact_line", "found_exact_line"),
                    ("Overloads and overrides accepted, import statements left out", "correct_with_overloads_and_overrides", "found_outside_imports")):
    print("\n%s\n\n| Language | freeCG | SpannerCG | CodeGraph |\n| --- | --- | --- | --- |" % title)
    for language, group in summary["languages"].items():
        print("| %s (%d) | %s |" % (language, group["projects"], " | ".join("%.2f / %.1f" % (group[t][a], group[t][b]) for t in TOOLS)))
print("\nUnjudged, and covered files that are not in the index")
for language, group in summary["languages"].items():
    print("| %s | %s |" % (language, " | ".join("%d (%.0f%%), %d" % (group[t]["unjudged"], 100 * group[t]["unjudged"] / (group[t]["unjudged"] + group[t]["confirmed"] + group[t]["wrong"]), group[t]["files_not_indexed"]) for t in TOOLS)))
print("\nIndex seconds and MB, all projects")
seen = {}
for key, project in summary["projects"].items():
    seen[key.split("/")[1]] = project
for tool in TOOLS:
    print(tool, round(sum(p[tool]["index_ms"] for p in seen.values()) / 1000), round(sum(p[tool]["database_bytes"] for p in seen.values()) / 1e6))
