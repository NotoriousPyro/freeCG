# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Turn what Perl noted (judge.sh, Judge.xs) into rows for neutral.py.

python baseline/accuracy/perl/rows.py REPO NAME.tsv OUT.jsonl

Perl knows the line of a name, or a line close to it, and what the name means. This script
only looks up the column in the source. It decides nothing about the meaning. Each row is
[file, line, column, name, [[file, line, name]...], note], and [file] is a file that Perl read.
"""
import collections, json, os, re, sys

repo, oracle, out = sys.argv[1:4]
rows = collections.defaultdict(list)
with open(oracle, encoding="utf-8", errors="replace") as f:
    for line in f:
        kind, *rest = line.rstrip("\n").split("\t")
        rows[kind].append(rest)

texts, paths = {}, {}


def path(name):
    """A path of the project, or None."""
    if name not in paths:
        own = re.sub(r"^/(work|src)/", "", name)
        own = os.path.normpath(own).replace("\\", "/")
        fine = not own.startswith(("/", "..", "(")) and ":" not in own and os.path.isfile(os.path.join(repo, own))
        paths[name] = own if fine else None
    return paths[name]


def comment(match):
    """A `#` between quotes starts no comment."""
    before = match.string[:match.start()]
    return match[0] if before.count("'") % 2 or before.count('"') % 2 else ""


def text(file):
    if file not in texts:
        with open(os.path.join(repo, file), encoding="utf-8", errors="replace") as f:
            lines = f.read().split("\n")
        pod, kept = False, []
        for line in lines:  # manuals and comments use nothing
            if re.match(r"__(END|DATA)__\s*$", line) and not pod:
                break
            start = re.match(r"=[a-zA-Z]", line)
            kept.append("" if pod or start else re.sub(r"(^|\s)#.*", comment, line))
            pod = (pod or bool(start)) and not line.startswith("=cut")
        texts[file] = kept
    return texts[file]


def bare(file):
    """The lines without the text of simple strings."""
    if file not in bares:
        simple = r"""(?<![\w$\\])'[^'\\]*'|(?<![\w$\\])"[^"\\]*\""""
        cut = lambda m: m[0] if "@{" in m[0] or "${" in m[0] else m[0][0] + " " * (len(m[0]) - 2) + m[0][0]
        bares[file] = [re.sub(simple, cut, line) for line in text(file)]
    return bares[file]


bares = {}


def near(file, line, pattern, before=6, after=1, lines=None):
    """The closest line with the name, mostly the line itself. Perl reads ahead."""
    lines = lines or text(file)
    for number in [line, *range(line - 1, line - before - 1, -1), *range(line + 1, line + after + 1)]:
        if 0 < number <= len(lines):
            found = [m.start(1) for m in re.finditer(pattern, lines[number - 1])]
            if found:
                return number, found
    return None, []


# Where each sub starts, by its full name.
starts = collections.defaultdict(set)
for name, place in rows["L"]:
    m = re.match(r"(.*):(\d+)-(\d+)$", place)
    if m and path(m[1]):
        starts[name].add((path(m[1]), int(m[2]), int(m[3])))
inside = collections.defaultdict(set)
for package, file in rows["P"]:
    if path(file):
        inside[package].add(path(file))
isa = {}
for package, *up in rows["I"]:
    if len(up) > len(isa.get(package, ())):
        isa[package] = up
# Attributes, by the call that made them.
made = collections.defaultdict(set)
roles = collections.defaultdict(set)
for package, name, file, line, *args in rows["D"]:
    if not path(file):
        continue
    if name in ("has", "attr"):
        for arg in args:
            made[package, arg.lstrip("+")].add((path(file), int(line)))
    elif name in ("with", "extends"):
        roles[package] |= set(args)
has = collections.defaultdict(set)
for package, name, *means in rows["N"]:
    has[package, name].add(tuple(means))


def head(file, line, name):
    """Perl counts from the brace of a sub, which can be on a later line."""
    for number in range(min(line, len(text(file))), max(line - 6, 0), -1):
        if re.search(r"\b(sub|method)\s+(\w+::)*%s\b" % re.escape(name), text(file)[number - 1]):
            return number
    return line


def attribute(file, line, name):
    """Perl says where the statement of an attribute ends."""
    for number in range(min(line, len(text(file))), max(line - 40, 0), -1):
        if re.search(r"^\s*(has|attr)\b.*(?<!\w)%s(?!\w)" % re.escape(name), text(file)[number - 1]):
            return number
    return line


def declared(means, called, here):
    """The places of the declaration that Perl found, [] if it is outside of the project,
    None if Perl does not say where it is."""
    package, name, file, line = means
    own = path(file)
    known = starts.get("%s::%s" % (package, name), ())
    if own and package not in inside:  # a sub that the program puts into a package of its own making
        return None
    if own:
        line = int(line)
        fit = [s for s in known if s[0] == own and (s[1] <= line <= s[2] or not line)]
        if fit:
            return [[own, head(own, max(fit)[1], name), name]]
    if name == "__ANON__" and not own and package not in inside:  # a wrapper of a module
        return None
    if (package, called) in made:
        return [[f, attribute(f, l, called), called] for f, l in made[package, called]]
    if own:
        return [[own, line, called]] if line else None
    if len(known) == 1:
        (f, l, _), = known
        return [[f, head(f, l, name), name]]
    if file == "(xs)" and package in inside and name != "__ANON__":  # a constant, by its package and name
        files = [here] if package == "main" else inside[package]
        return [[f, None, name] for f in files]
    if name == "__ANON__":  # a wrapper that a module put around the sub
        return None
    return [] if package not in inside or package == "main" else None


def overridden(means):
    """The same method in the classes above."""
    package, name = means[:2]
    found = []
    line = isa.get(package, [package])
    for up in dict.fromkeys([*line, *(r for c in line for r in sorted(roles.get(c, ())))]):
        for other in has.get((up, name), ()):
            if other[0] == up:
                found += declared(other, name, None) or []
    return found


uses = collections.defaultdict(list)
files = {p for p in map(path, (r[1] for r in rows["Q"])) if p} | {p for fs in inside.values() for p in fs}
lost = collections.Counter()


def add(file, line, columns, name, targets, note=""):
    for column in columns:
        old = uses[file, line, column, name, note]
        old += [t for t in targets if t not in old]


def last(name):
    return re.split(r"::", name.rstrip(":"))[-1]


FUNCTION = r"(?<![\w$@%%])(?<!->)(?<!sub )(?<!::)(?:&|::)?%s(%s)(?![\w])(?!\s*=>)(?!::)"
for package, name, file, line, *means in rows["F"]:
    file = path(file)
    if not file or means == ["-"] or name.startswith("CORE::"):
        continue
    targets = declared(means, last(name), file)
    front = name[:len(name) - len(last(name))].lstrip(":")
    number, columns = near(file, int(line), FUNCTION % (re.escape(front), re.escape(last(name))), lines=bare(file))
    if not number or targets is None:
        lost["function"] += 1
        continue
    add(file, number, columns, last(name), targets, "silent" if means[1] == "AUTOLOAD" else "")

package_at = {}


def packages(name):
    """Where a package is declared, in the files that Perl compiled it from."""
    if name not in package_at:
        pattern = r"\s*(?:\{\s*)?(?:package|class|role)\s+(?:#.*)?%s\s*(?:[;{:]|\s[\d.v]+|isa\b|$)" % re.escape(name)
        package_at[name] = [[f, i, last(name)] for f in sorted(inside.get(name, ())) for i, row in enumerate(text(f), 1) if re.match(pattern, row)]
    return package_at[name]


def method(name, file, line, means, all_above=True):
    if means == ["-"]:
        return
    targets = declared(means, last(name), file)
    number, columns = near(file, line, r"->\s*(?:\w+::)*(%s)(?!\w)" % re.escape(last(name)), 3, 2)
    if not number:
        number, columns = near(file, line, r"(?<![\w$@%%])(%s)(?!\w)" % re.escape(last(name)), 3, 2)
    if not number or targets is None:
        lost["method"] += 1
        if os.environ.get("LOST"):
            print("lost", file, line, name, means)
        return
    if means[1] == "AUTOLOAD" and last(name) != "AUTOLOAD":
        add(file, number, columns, last(name), [], "silent")
        return
    add(file, number, columns, last(name), targets + (overridden(means) if targets else []))


for package, name, file, line, *means in rows["M"]:
    if path(file):
        method(name, path(file), int(line), means)
ran = set(uses)
for package, name, file, line, class_, *means in rows["S"]:
    file, class_ = path(file), class_.lstrip(":").removesuffix("::")
    if not file:
        continue
    method(name, file, int(line), means)
    number, columns = near(file, int(line), r"(?<![\w$@%%:])(?:::)?((?<!\w)%s)(?![\w])(?!::\w)" % re.escape(class_), 6, 1)
    if number:
        places = packages(class_)
        if places or class_ not in inside:
            skip = len(class_) - len(last(class_))
            add(file, number, [c + skip for c in columns], last(class_), places)

loaded = collections.defaultdict(set)
for name, file in rows["Q"]:
    loaded[name].add(path(file))
for package, file, line, name in rows["R"]:
    file = path(file)
    if not file or name not in loaded and not path(name):
        continue
    written = name[:-3].replace("/", "::") if name.endswith(".pm") else name.rsplit("/", 1)[-1]
    number, _ = near(file, int(line), r"(?<![\w:])(%s)(?![\w])" % re.escape(written))
    targets = {t for t in loaded.get(name) or {path(name)}}
    if number:
        uses[file, number, None, "", "include"] += [[t, 1, ""] for t in targets if t and t != file]

# Names in lists: parents, imports and exports. Perl says what the package got from them.
PARENTS = re.compile(r"(?:\buse\s+(?:parent|base|Mojo::Base)\b|^\s*(?:extends|with)\b|@(?:\w+::)*ISA\b)[^;]*", re.M)
LISTS = re.compile(r"(?:\buse\s+[\w:]+|@EXPORT(?:_OK)?\s*=)([^;]*)")
for file in sorted(files):
    whole = "\n".join(text(file))
    offsets = [0] + [m.end() for m in re.finditer("\n", whole)]
    heads = [(m.start(), m[1]) for m in re.finditer(r"^\s*package\s+([\w:]+)", whole, re.M)]
    def around(at):
        return next((name for start, name in reversed(heads) if start <= at), "main")
    def place(at):
        line = next(i for i in range(len(offsets), 0, -1) if offsets[i - 1] <= at)
        return line, at - offsets[line - 1]
    for statement in PARENTS.finditer(whole):
        package = around(statement.start())
        for m in re.finditer(r"(?<![\w:$@%-])[A-Z]\w*(?:::\w+)*(?![\w:])", statement[0]):
            if m[0] == "Mojo::Base" and "-base" not in statement[0]:
                continue
            if m[0] in isa.get(package, ())[1:] or m[0] in roles[package] or m[0] in isa.get(package, ()):
                line, column = place(statement.start() + m.start())
                if packages(m[0]) or m[0] not in inside:
                    add(file, line, [column + len(m[0]) - len(last(m[0]))], last(m[0]), packages(m[0]))
    for statement in LISTS.finditer(whole):
        package = around(statement.start())
        for m in re.finditer(r"(?<![\w:$@%>-])&?([A-Za-z_]\w*)(?![\w:]|\s*=>)", statement[1]):
            found = {means for means in has.get((package, m[1]), ())}
            targets = [declared(means, m[1], file) for means in found]
            if targets and None not in targets and package != "main":
                line, column = place(statement.start(1) + m.start(1))
                add(file, line, [column], m[1], [t for ts in targets for t in ts])

with open(out, "w", encoding="utf-8", newline="\n") as f:
    for file in sorted(files):
        f.write(json.dumps([file]) + "\n")
    for (file, line, column, name, note), targets in sorted(uses.items(), key=lambda u: tuple(str(x) for x in u[0])):
        f.write(json.dumps([file, line, column, name, targets, note]) + "\n")
print(len(files), "files", len(uses), "uses", dict(lost), "without a place")
