# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Make the table of all languages from the counts beside this file.

python baseline/accuracy/table.py            print it for baseline/accuracy/README.md
python baseline/accuracy/table.py --check    compare it with that file and the main README
"""
import json, pathlib, re, sys

HERE = pathlib.Path(__file__).parent
TOOLS = ("freecg", "spannercg", "codegraph")
# Key, name, judge, section of the page.
LANGUAGES = [
    ("typescript", "TS/JS", "TypeScript compiler", "the-rule"),
    ("rust", "Rust", "rust-analyzer", "the-rule"),
    ("go", "Go", "go/types", "the-rule"),
    ("python", "Python", "pyright", "the-rule"),
    ("c", "C", "clang", "the-rule"),
    ("cpp", "C++", "clang", "the-rule"),
    ("java", "Java", "javac", "the-rule"),
    ("kotlin", "Kotlin", "Kotlin compiler", "the-rule"),
    ("scala", "Scala", "Scala compiler", "the-rule"),
    ("csharp", "C#", "Roslyn", "the-rule"),
    ("vbnet", "VB.NET", "Roslyn", "the-rule"),
    ("dart", "Dart", "Dart analyzer", "the-rule"),
    ("swift", "Swift", "Swift compiler", "the-rule"),
    ("objc", "Objective-C", "clang", "the-rule"),
    ("php", "PHP", "PHPStan", "the-rule"),
    ("ruby", "Ruby", "calls seen while its tests run", "the-rule"),
    ("lua", "Lua", "lua-language-server", "lua-and-luau"),
    ("luau", "Luau", "luau-lsp", "lua-and-luau"),
    ("elixir", "Elixir", "Elixir compiler", "elixir"),
    ("haskell", "Haskell", "GHC", "haskell"),
    ("powershell", "PowerShell", "parser and `Get-Command` of PowerShell", "powershell-and-bash"),
    ("bash", "Bash", "calls seen while its tests run", "powershell-and-bash"),
    ("perl", "Perl", "what Perl binds while the tests run", "perl"),
    ("notebook", "Jupyter notebooks", "pyright on the cells", "notebooks-and-pages"),
    ("web", "HTML and CSS", "parsers of pages, sheets and scripts", "notebooks-and-pages"),
    ("elisp", "Emacs Lisp", "Emacs", "emacs-lisp"),
    ("maven", "Maven builds", "Maven", "builds-of-maven-and-gradle"),
    ("gradle", "Gradle builds", "Gradle", "builds-of-maven-and-gradle"),
    ("lean", "Lean 4", "Lean compiler", "lean"),
]
FILES = ("lua", "shells", "perl", "elixir", "haskell", "elisp", "lean", "web", "builds")


def read(name):
    return json.loads((HERE / (name + ".json")).read_text("utf-8"))


def counts():
    """For each language and tool: confirmed, wrong, links of the judge, those found, projects."""
    all = {}

    def add(key, tool, *own):
        sums = all.setdefault((key, tool), [0] * 5)
        sums[:] = [a + b for a, b in zip(sums, own)]

    for key, language in read("summary")["languages"].items():
        for tool in TOOLS:
            t = language[tool]
            add(key, tool, t["confirmed"], t["wrong"], t["links"], t["links_found"], language["projects"])
    for name in FILES:
        for project_name, p in read(name)["projects"].items():
            key = p.get("language") or p.get("kind") or name
            if not any(tool in p for tool in TOOLS):
                p = {**p, "freecg": p}
            for tool in filter(p.__contains__, TOOLS):
                t = p[tool]
                links = p.get("links_judged") or p.get("facts") or p["links"]
                found = t.get("links_found") or t.get("found_facts")
                if isinstance(links, dict):
                    links = sum(n for kind, n in links.items() if kind != "data")
                elif key == "web":
                    links = p["uses"]
                if found is None:
                    # Only the share is stored.
                    found = links * t["found"] / 100
                # Two parts of Mathlib were measured.
                add(key, tool, t["confirmed"], t.get("wrong", 0), links, found, project_name != "mathlib-held")
    return all


def share(part, whole):
    """In percent. Never 100 if something is missing."""
    exact = 100 * part / whole
    return "%.2f" % (99.99 if part < whole and exact >= 99.995 else exact)


ALL = counts()


def cells(key):
    for tool in TOOLS:
        own = ALL.get((key, tool))
        yield own and (share(own[0], own[0] + own[1]), "%.1f" % (100 * own[3] / own[2]), round(own[4]))


def table():
    yield "| Language (projects) | Judge | freeCG | SpannerCG | CodeGraph |"
    yield "| --- | --- | ---: | ---: | ---: |"
    for key, name, judge, section in LANGUAGES:
        own, *others = cells(key)
        others = ["%s / %s" % o[:2] if o else "not indexed" for o in others]
        yield "| [%s](#%s) (%d) | %s | **%s** / **%s** | %s |" % (name, section, own[2], judge, own[0], own[1], " | ".join(others))


def check():
    page = (HERE / "README.md").read_text("utf-8")
    wrong = [row for row in table() if row not in page.splitlines()]
    main = (HERE.parent.parent / "README.md").read_text("utf-8")
    for key, name, judge, _ in LANGUAGES:
        row = re.search(r"^\| %s \((\d+)\) \| (.*?) \| (.*) \|$" % re.escape(name), main, re.M)
        if not row:
            wrong.append("README.md has no row for " + name)
            continue
        given = [c.strip("*% ") for c in row[3].split(" | ")]
        own = list(cells(key))
        for tool, cell in enumerate(own):
            for at, value in enumerate(cell[:2] if cell else ("not indexed",) * 2):
                shown = given[tool + 3 * at]
                close = shown == value
                if cell and shown != "not indexed":
                    # One decimal, and 99.97 is not shown as 100.
                    close = abs(float(shown) - float(value)) <= 0.0501 or (shown, value[:4]) == ("99.9", "99.9")
                    close = close and (float(shown) < 100 or float(value) == 100)
                if not close:
                    wrong.append("README.md, %s, %s: %s, but the counts give %s" % (name, TOOLS[tool], shown, value))
        if int(row[1]) != own[0][2] or row[2] != judge:
            wrong.append("README.md, %s: %s projects, %s" % (name, row[1], row[2]))
    return wrong


sys.stdout.reconfigure(encoding="utf-8")
if "--check" in sys.argv:
    wrong = check()
    print("\n".join(wrong) or "all figures agree with the counts")
    sys.exit(bool(wrong))
print("\n".join(table()))
