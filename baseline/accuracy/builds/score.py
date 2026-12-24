# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Compare the links of a build with what Maven or Gradle says about it.

python baseline/accuracy/builds/score.py FACTS REPO GRAPH.sqlite [--out F] [--list wrong|missed|unjudged|confirmed] [--sort S] [--limit N]

FACTS is from maven.sh (.tsv) or gradle.sh (.jsonl). A link is a file, a line and the declaration.

Maven gives the file and the line of each fact, so its links are compared as they are. The line of a
use of a property is found in the text, and Maven says what the name means in that project.

Gradle gives the line of a dependency by its stack. It has no line for other facts. For these the
text of the line must name the target, and Gradle must have it: a project with that path, an alias
of the catalog, a task with that relation, a plugin of that ID. A dependency whose lines do not name
the project comes from a loop over projects. Its sort is `loop`, and "found" is without those,
"found_with_loops" with them. A link is wrong if Gradle has the
place or the name with another meaning, and unjudged if it never read that file or project.
"""
import argparse, collections, json, os, posixpath, random, re, sqlite3, subprocess, sys, tomllib

parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
parser.add_argument("facts"), parser.add_argument("repo"), parser.add_argument("graph")
parser.add_argument("--out"), parser.add_argument("--list"), parser.add_argument("--sort")
parser.add_argument("--limit", type=int, default=20), parser.add_argument("--seed", type=int, default=1)
args = parser.parse_args()
sys.stdout.reconfigure(encoding="utf-8")

db = sqlite3.connect("file:%s?mode=ro" % args.graph.replace("\\", "/"), uri=True)
Node = collections.namedtuple("Node", "kind name qualified file line end")
nodes = {n[0]: Node(*n[1:]) for n in db.execute("SELECT id, kind, name, qualified_name, file_path, start_line, end_line FROM nodes")}
by = "maven" if args.facts.endswith(".tsv") else "gradle"
links = []
for source, target, line, meta in db.execute("SELECT source, target, line, metadata FROM edges WHERE kind != 'contains'"):
    if '"resolvedBy":"%s"' % by in (meta or "").replace(" ", ""):
        links.append((nodes[source], line, nodes[target]))
files = set(subprocess.run(["git", "-C", args.repo, "ls-files"], capture_output=True, text=True, encoding="utf-8").stdout.split("\n"))
cache = {}


def blank(text):
    return re.sub(r"[^\n]", " ", text)


def lines(file):
    """The lines of a file without its comments."""
    if file not in cache:
        with open(os.path.join(args.repo, file), encoding="utf-8", errors="replace") as f:
            text = f.read()
        if file.endswith(".xml"):
            text = re.sub(r"<!--.*?-->", lambda m: blank(m[0]), text, flags=re.S)
        elif not file.endswith(".toml"):
            text = re.sub(r'"""(?:.|\n)*?"""|"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\'|/\*(?:.|\n)*?\*/|//[^\n]*',
                          lambda m: blank(m[0]) if m[0].startswith("/") else m[0], text)
        cache[file] = text.split("\n")
    return cache[file]


confirmed, wrong, unjudged = [], [], []
wanted, found = {}, set()  # (sort, file, line, target) of the judge
listed = {"confirmed": confirmed, "wrong": wrong, "unjudged": unjudged}


def judge(sort, link, state, key=None):
    listed[state].append((sort, link))
    if key is not None:
        found.add((sort, *key))


def want(sort, *key):
    wanted[(sort, *key)] = True


def maven():
    rows = [line.rstrip("\n").split("\t") for line in open(args.facts, encoding="utf-8")]
    needs, children, parents, props, read = collections.defaultdict(set), collections.defaultdict(set), collections.defaultdict(set), collections.defaultdict(set), set()
    for how, *row in rows:
        if how == "module":
            read.add(row[0])
        elif how == "parent":
            parents[row[0]].add(row[1])
            want("parent", row[0], 0, row[1])
        elif how == "child":
            children[row[0], int(row[1])].add(row[2])
            want("child", row[0], int(row[1]), row[2])
        elif how == "prop":
            if row[2] != "null":
                props[row[0], row[1]].add((row[2], int(row[3])))
        else:
            target = row[5]
            needs[row[0], int(row[1])].add(target)
            if target != "null" and target != row[0]:
                want("need", row[0], int(row[1]), target)
    for file in read:
        for number, text in enumerate(lines(file), 1):
            for name in re.findall(r"\$\{([^}<\n]+)\}", text):
                if props.get((file, name)):
                    want("property", file, number, name)
    above = {f: next((i for i, t in enumerate(lines(f), 1) if "<parent>" in t), 0) for f in read}
    under = {f: next((i for i, t in enumerate(lines(f), 1) if "</parent>" in t), 0) for f in read}
    for link in links:
        source, line, target = link
        file = source.file
        if file not in read:
            judge("fixture", link, "unjudged")
        elif target.kind == "property":
            known = props.get((file, target.name), set())
            good = any(f == target.file and target.line <= at <= target.end for f, at in known)
            judge("property", link, "confirmed" if good else "wrong", (file, line, target.name) if good else None)
        elif above[file] <= line <= under[file]:
            good = target.file in parents[file]
            judge("parent", link, "confirmed" if good else "wrong", (file, 0, target.file) if good else None)
        elif (file, line) in children:
            good = target.file in children[file, line]
            judge("child", link, "confirmed" if good else "wrong", (file, line, target.file) if good else None)
        elif (file, line) in needs:
            good = target.file in needs[file, line]
            judge("need", link, "confirmed" if good else "wrong", (file, line, target.file) if good else None)
        else:
            judge("need", link, "unjudged")  # in a profile that no run had, or of a plugin


def camel(name):
    first, *rest = re.split(r"[-_. ]", name)
    return first + "".join(p[:1].upper() + p[1:] for p in rest)


def flat(text):
    return re.sub(r"[^a-z0-9]", "", text.lower())


def gradle():
    rows = [json.loads(line) for line in open(args.facts, encoding="utf-8")]
    root = "/work/" + posixpath.basename(args.repo.replace("\\", "/").rstrip("/"))
    local = lambda path: None if path is None or not (path + "/").startswith(root + "/") else path[len(root) + 1:]
    projects, build_files, tasks, plugins, scripts, catalogs, properties = {}, {}, {}, {}, set(), {}, set()
    deps, libs, at_line = collections.defaultdict(set), collections.defaultdict(set), collections.defaultdict(list)
    names = collections.defaultdict(list)
    for file in files:
        names[posixpath.basename(file)].append(file)

    def place(frames, folder):
        """The innermost line of a script of this project."""
        for name, line, _ in frames:
            if name.startswith("/"):
                file = local(name)
                if file in files:
                    return file, line
                continue
            near = [f for f in names[name] if posixpath.dirname(f) == folder] or names[name]
            if len(near) == 1:
                return near[0], line
        return None

    for how, *row in rows:
        if how == "project":
            build, path, folder, file = row
            projects[local(build), path] = local(folder)
            build_files[local(folder)] = local(file)
        elif how in ("dep", "constraint"):
            at = place(row[3], local(row[0]))
            if at and local(row[2]) is not None:
                deps[at].add(local(row[2]))
        elif how == "lib":
            at = place(row[5], local(row[0]))
            if at:
                libs[at].add((row[2], row[3]))
        elif how == "task":
            tasks[local(row[0]), row[1]] = (row[2], {n for _, n in row[3]})
        elif how == "plugin":
            if row[2]:
                plugins.setdefault(row[2], set()).add(row[3])
        elif how == "script":
            scripts.add(local(row[2]))
        elif how == "catalog":
            catalogs[local(row[0]), row[1]] = row[2]
        elif how == "property":
            properties.add(row[1])
    builds = {b for b, _ in projects}
    by_folder = {folder: (build, path) for (build, path), folder in projects.items()}
    task_names = {name for _, name in tasks}
    typed = {}
    for (build, path), folder in projects.items():
        typed.setdefault(".".join(camel(p) for p in path.split(":") if p), set()).add(folder)
    text_scripts = [f for f in files if f.endswith((".gradle", ".gradle.kts"))]
    judged = [f for f in text_scripts if f in scripts or f in build_files.values() or posixpath.basename(f).rsplit(".gradle", 1)[0].removesuffix(".settings") in plugins or posixpath.basename(f).startswith("settings.gradle")]
    own_plugins = {}
    for id, classes in plugins.items():
        for f in text_scripts:
            stem = posixpath.basename(f).rsplit(".gradle", 1)[0].removesuffix(".settings")
            if "src/" in f and flat(stem) + "plugin" in {flat(c) for c in classes}:
                own_plugins.setdefault(id, set()).add(f)
        for c in classes:
            simple = c.rsplit(".", 1)[-1]
            for ext in ("kt", "java", "groovy"):
                own_plugins.setdefault(id, set()).update(f for f in names[f"{simple}.{ext}"])
    declared = set()
    for f in judged:
        whole = "\n".join(lines(f))
        declared |= set(re.findall(r"""(?:register|create|maybeCreate)(?:<[^(]*>)?\(\s*(?:name:\s*)?["']([\w-]+)["']""", whole)) | set(re.findall(r"\bval\s+(\w+)\s*(?::[^=\n]*)?by\s+(?:tasks\.)?(?:registering|creating)", whole)) | set(re.findall(r"""^\s*task\s*\(?["']?([\w-]+)""", whole, re.M))
    related = collections.defaultdict(set)
    for (folder, name), (all, raw) in tasks.items():
        for how in all.values():
            for _, other in how:
                related[other].add(name)
        for other in raw:
            related[other].add(name)

    def in_project(file, path):
        """Folders of the projects with this path that the file can mean."""
        return {folder for (_, p), folder in projects.items() if p == path}

    def aliases(chain):
        """What a chain means by the aliases that Gradle has."""
        catalog, _, rest = chain.partition(".")
        out = set()
        for (_, name), all in catalogs.items():
            if name != catalog:
                continue
            sort, tail = "libraries", rest
            for key in ("versions", "plugins", "bundles"):
                if rest.startswith(key + "."):
                    sort, tail = key, rest[len(key) + 1:]
            while tail and tail not in all[sort]:
                tail = tail.rpartition(".")[0]
            if tail:
                out.add((sort, tail))
        return out

    # What the text names and Gradle has
    for file in judged:
        settings = posixpath.basename(file).startswith("settings.gradle")
        for number, text in enumerate(lines(file), 1):
            for path in re.findall(r"""(?<![\w.])project\(\s*(?:path\s*[:=]\s*)?["'](:[\w:.-]*)["']""", text):
                if in_project(file, path) and not settings:
                    want("project", file, number, path)
            for chain in re.findall(r"(?<![\w.$\"'/-])projects((?:\.\w+)+)", text):
                chain = chain[1:]
                while chain and chain not in typed:
                    chain = chain.rpartition(".")[0]
                if chain:
                    for (_, path) in {by_folder[f] for f in typed[chain]}:
                        want("project", file, number, path)
            for chain in re.findall(r"(?<![\w$\"'/-])(?:rootProject\.)?(\w+(?:\.\w+)+)", text):
                for sort, alias in aliases(chain):
                    want("catalog", file, number, sort, alias)
            if re.search(r"\b(dependsOn|finalizedBy|mustRunAfter|shouldRunAfter)\b", text):
                part = re.split(r"\b(?:dependsOn|finalizedBy|mustRunAfter|shouldRunAfter)\b", text, maxsplit=1)[1]
                for word in set(re.findall(r"[\w-]+", part)):
                    if word in declared and related.get(word):
                        want("task", file, number, word)
            for id in re.findall(r"""(?:\bid\s*\(?\s*|plugin\s*[:=]\s*)["']([\w.-]+)["']|^\s*`([\w.-]+)`""", text):
                id = id[0] or id[1]
                if own_plugins.get(id):
                    want("plugin", file, number, id)
    for (file, line), targets in deps.items():
        near = " ".join(lines(file)[line - 1:line + 2])
        for target in targets:
            path = by_folder.get(target, (None, target))[1]
            last = path.rsplit(":", 1)[-1]
            named = path == ":" or re.search(r"(?<![\w-])(?:%s|%s)(?![\w-])" % (re.escape(last), re.escape(camel(last))), near)
            want("project" if named else "loop", file, line, path)
    for file in scripts:
        if file in files and file not in build_files.values() and not posixpath.basename(file).startswith("settings.gradle"):
            want("script", file)
    for (build, path), folder in projects.items():
        if build_files[folder] in files and posixpath.join(build, "settings.gradle") in {f.removesuffix(".kts") for f in files}:
            want("module", build, path)
        if path == ":" and build and not build.endswith("buildSrc"):
            want("build", build)
    for file in files:
        if file.endswith(".versions.toml") and catalogs:
            with open(os.path.join(args.repo, file), "rb") as f:
                toml = tomllib.load(f)
            for sort in ("libraries", "plugins"):
                for alias, value in toml.get(sort, {}).items():
                    ref = value.get("version") if isinstance(value, dict) else None
                    if isinstance(ref, dict) and "ref" in ref:
                        want("inside", file, alias, ref["ref"])
            for alias, value in toml.get("bundles", {}).items():
                for one in value:
                    want("inside", file, alias, one)

    for link in links:
        source, line, target = link
        file = source.file
        text = lines(file)[line - 1]
        near = " ".join(lines(file)[max(0, line - 1):line + 2])
        sort = "other"
        if file.endswith(".toml"):
            key = (file, source.name, target.name)
            good = ("inside", *key) in wanted or ("inside", file, source.name, target.name) in wanted
            judge("inside", link, "confirmed" if good else "wrong", key if good else None)
        elif posixpath.basename(file).startswith("settings.gradle") and source.kind == "module":
            build, path = posixpath.dirname(file), source.qualified
            if (build, path) not in projects:
                judge("module", link, "unjudged")
            else:
                good = build_files[projects[build, path]] == target.file
                judge("module", link, "confirmed" if good else "wrong", (build, path) if good else None)
        elif file not in judged:
            judge("file", link, "unjudged")
        elif target.kind == "module":
            folders = {f for (b, p), f in projects.items() if p == target.qualified and b == posixpath.dirname(target.file)}
            here = deps.get((file, line), set())
            named = re.search(r"""["']:?%s["']""" % re.escape(target.qualified.lstrip(":")), near) or any(
                camel(target.qualified.rsplit(":", 1)[-1]) in t for t in re.findall(r"projects\.([\w.]+)", near)) or target.qualified == ":" and "projects." in near
            if not folders:
                judge("project", link, "unjudged")
            elif here & folders or named:
                judge("project", link, "confirmed", (file, line, target.qualified))
            else:
                judge("project", link, "wrong")
        elif target.kind == "constant":
            group = target.qualified.split(".")
            sort_, alias = (group[1], ".".join(group[2:])) if group[1] in ("versions", "plugins", "bundles") else ("libraries", ".".join(group[1:]))
            known = [all[sort_][alias] for (_, _), all in catalogs.items() if alias in all[sort_]]
            chains = re.findall(r"\w+(?:\.\w+)+", text)
            by_name = any((sort_, alias) in aliases(c) for c in chains) or alias in [re.sub("[-_]", ".", a) for a in re.findall(r"find\w+\(\"([\w.-]+)\"", text)]
            here = libs.get((file, line))
            if not known:
                judge("catalog", link, "unjudged")
            elif sort_ == "libraries" and here and not any(tuple(k[:2]) in here for k in known) and not by_name:
                judge("catalog", link, "wrong")
            else:
                judge("catalog", link, "confirmed" if by_name else "wrong", (file, line, sort_, alias) if by_name else None)
        elif target.kind == "function":
            name = target.name
            if name not in task_names:
                judge("task", link, "unjudged")
                continue
            if source.kind == "function":
                pairs = [(t, v) for t, v in tasks.items() if t[1] == source.name]
                good = any(name in v[1] or any(n == name for how in v[0].values() for _, n in how) for _, v in pairs) or source.name in related[name]
            else:
                good = bool(related[name]) or re.search(r"\b%s\b" % re.escape(name), near)
            if not re.search(r"(?<![\w-])%s(?![\w-])" % re.escape(name), near):
                judge("task", link, "unjudged")  # by a variable with another name
            else:
                judge("task", link, "confirmed" if good else "wrong", (file, line, name) if good else None)
        elif target.kind == "property":
            judge("property", link, "confirmed" if target.name in properties and target.name in near else "unjudged" if target.name not in properties else "wrong")
        elif target.kind in ("file", "class"):
            ids = [i for i in re.findall(r"[\w.-]+", text) if target.file in own_plugins.get(i, ())]
            if ids:
                judge("plugin", link, "confirmed", (file, line, ids[0]))
            elif target.file in scripts and target.file not in build_files.values() and not posixpath.basename(target.file).startswith("settings"):
                judge("script", link, "confirmed", (target.file,))
            elif re.match(r"\s*includeBuild", text) or posixpath.basename(target.file).startswith("settings"):
                build = posixpath.dirname(target.file)
                judge("build", link, "confirmed" if build in builds else "unjudged", (build,))
            elif target.file.endswith(".toml"):
                judge("toml", link, "confirmed" if posixpath.basename(target.file) in near else "wrong")
            else:
                judge("plugin", link, "wrong")
        else:
            judge("other", link, "wrong")


(maven if by == "maven" else gradle)()
sorts = sorted({s for part in listed.values() for s, _ in part} | {k[0] for k in wanted})
missed = [k for k in wanted if k not in found]
percent = lambda a, b: round(100 * a / b, 2) if b else None


def figures(sort=None):
    fits = lambda s: sort is None and s != "loop" or s == sort
    good, bad, open_ = (sum(fits(s) for s, _ in part) for part in (confirmed, wrong, unjudged))
    uses, hits = sum(fits(k[0]) for k in wanted), sum(fits(k[0]) and k in found for k in wanted)
    return {"links": good + bad + open_, "confirmed": good, "wrong": bad, "unjudged": open_, "correct": percent(good, good + bad), "facts": uses, "found_facts": hits, "found": percent(hits, uses)}


result = {**figures(), "judged": percent(len(confirmed) + len(wrong), len(links)), "sorts": {s: figures(s) for s in sorts}}
print({k: v for k, v in result.items() if k != "sorts"})
if "loop" in sorts:
    result["found_with_loops"] = percent(sum(k in found for k in wanted), len(wanted))
    print("  with loops", result["found_with_loops"])
for sort in sorts:
    print(f"  {sort:9}", result["sorts"][sort])
if args.out:
    json.dump(result, open(args.out, "w", encoding="utf-8", newline="\n"), indent=1)
if args.list:
    if args.list == "missed":
        rows = [(k[0], k) for k in missed]
    else:
        rows = listed[args.list]
    rows = [r for r in rows if not args.sort or r[0] == args.sort]
    random.Random(args.seed).shuffle(rows)
    for sort, row in rows[:args.limit]:
        if args.list == "missed":
            text = lines(row[1])[row[2] - 1].strip()[:110] if len(row) > 3 and isinstance(row[2], int) and row[2] else ""
            print(sort, *row[1:], "|", text)
        else:
            source, line, target = row
            print(sort, f"{source.file}:{line} [{source.kind} {source.name}] > {target.file}:{target.line} {target.kind} {target.qualified} |", lines(source.file)[line - 1].strip()[:110])
