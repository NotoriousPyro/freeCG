# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Turn what a compiler said about a project into the neutral rows that score.py reads.

python baseline/accuracy/neutral.py FORMAT REPO OUT.jsonl ORACLE...

FORMAT names the audit whose oracle wrote ORACLE: jvm, clang, php, ruby, lsp (Go and
Python), dotnet (C#, VB.NET, Dart and Swift), lean (directories with .ilean files), elixir (rows of
elixir/trace.exs), powershell, bash and perl (rows of powershell/judge.ps1, bash/calls.py and perl/rows.py), haskell (rows of haskell/Dump.hs),
elisp (rows of elisp/judge.el),
lua (rows of lua/ask.py) or rust
(PREFIX=INDEX.scip). REPO is the checkout that
the oracle read. TypeScript rows come from `ts-audit/audit.cjs --dump OUT.jsonl`.

The first line of OUT holds the files that the compiler read. Each other line is one use:

    [file, first line, line, column, name, [[file, line, column, name]...], note]

Columns count characters from 0. `line` holds the name and `first line` the start of the
expression that the name ends, `a` in `a.b().name()`, or of the import statement that it is
listed in. Targets are declarations in the project, by the place of their name. A target without a name is a whole file, one without a line is found by its name. No target
means that the name is bound to something that is not in the project. A name that the
compiler could not bind has no row. A note says more about a target:

    local    a parameter or local variable
    macro    a C macro, which has no place in the oracle
    include  an import of a whole file
    silent   the judge cannot tell what the name stands for
    open     clang saw a declaration without a definition
    front    a module in front of a name that is itself linked
    implements  a function is the callback of a behaviour
    quoted   a quoted name of Emacs Lisp, which only confirms a link
    A B|sel  an Objective-C message `sel` for a receiver of class A, whose superclass is B

Names in comments are left out, also when a compiler reads references in them.
"""
import bisect, collections, functools, importlib.util, json, os, re, sys

HERE = os.path.dirname(os.path.abspath(__file__))
HASH = (".py", ".pyw", ".rb", ".php", ".rake", ".gemspec", ".ru")
STRINGS = r"""(?:"{3}.*?"{3}|'{3}.*?'{3}|"(?:\\.|[^"\\\n])*"|%s)"""
QUOTED, CHARACTER = r"'(?:\\.|[^'\\\n])*'", r"'(?:\\[^'\n]*|[^'\\\n])'"
OPEN, CLOSE = {"(": ")", "[": "]", "{": "}"}, {")", "]", "}"}
LINKS = {".", "?.", "->", "?->", "::", "&.", "!!.", "!."}


# A line of VB.NET goes on after ` _`. Names in brackets are plain names.
BASIC = re.compile(r"""\s+|(?<=\s)_[ \t]*(?=\r?\n)|'[^\n]*|\brem\b[^\n]*|"(?:""|[^"\n])*"|\[\w+\]|[^\W\d]\w*|\d\w*|\?\.|.""", re.S | re.I)


LUA = re.compile(r"""\s+|--\[(=*)\[.*?\]\1\]|--[^\n]*|\[(=*)\[.*?\]\2\]|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|[^`\\])*`|[^\W\d]\w*|\d\w*|::|\.\.\.?|.""", re.S)


def lexer(path):
    if path.endswith(".vb"):
        return BASIC
    if path.endswith((".lua", ".luau")):
        return LUA
    hashes = path.endswith(HASH)
    single = QUOTED if hashes or path.endswith((".dart", ".js", ".ts")) else CHARACTER
    comments = r"\#[^\n]*|" if hashes and not path.endswith(".php") else r"//[^\n]*|/\*.*?\*/|" + (r"\#(?!\[)[^\n]*|" if hashes else "")
    return re.compile(r"\s+|" + comments + STRINGS % single + r"|`[^`\n]+`|[^\W\d][\w$]*|\d\w*|\?->|\?\.|!!\.|!\.|&\.|->|::|.", re.S)


class Source:
    """A file with its tokens. Offsets count characters."""
    def __init__(self, repo, path):
        self.path, self.lua = path, path.endswith((".lua", ".luau"))
        with open(os.path.join(repo, path), "rb") as f:
            self.data = f.read()
        self.text = self.data.decode("utf-8", "surrogateescape")
        self.starts = [0] + [m.end() for m in re.finditer("\n", self.text)]
        self.ascii = self.text.isascii()
        self.lexed = None

    def line(self, offset):
        return bisect.bisect_right(self.starts, offset)

    def row(self, line):
        return "" if line > len(self.starts) else self.text[self.starts[line - 1]:self.starts[line] if line < len(self.starts) else None]

    def at(self, line, column, units="utf-16-le"):
        start = self.starts[min(line, len(self.starts)) - 1]
        if self.ascii:
            return start + column
        size = 2 if units == "utf-16-le" else 1
        row = self.text[start:start + column].encode(units, "surrogatepass" if size == 2 else "surrogateescape")
        return start + len(row[:column * size].decode(units, "ignore"))

    def of_units(self, offset, units):
        """Character offset of an offset in bytes or UTF-16 units of the file."""
        if self.ascii:
            return offset
        if units == "bytes":
            return len(self.data[:offset].decode("utf-8", "surrogateescape"))
        if not hasattr(self, "wide"):
            self.wide = [i for i, c in enumerate(self.text) if c > "\uffff"]
        return offset - sum(1 for n, i in enumerate(self.wide) if i + n < offset)

    def place(self, offset):
        line = self.line(offset)
        return line, offset - self.starts[line - 1]

    def tokens(self):
        if self.lexed is None:
            found, partner, stack, self.comments, self.around = [], {}, [], [], []
            for m in lexer(self.path).finditer(self.text):
                text = m.group()
                basic = self.path.endswith(".vb") and (text == "_" and "\n" in self.text[m.end():m.end() + 200].split("_")[0][:80].lstrip(" \t\r")[:1] or re.match(r"'|rem\b", text, re.I))
                if text[0].isspace() or basic or text.startswith(("--",) if self.lua else ("//", "/*")) or not self.lua and text[0] == "#" and len(text) > 1:
                    if not text[0].isspace() and text != "_":
                        self.comments.append((m.start(), m.end()))
                    continue
                if text in OPEN:
                    stack.append(len(found))
                elif text in CLOSE:
                    if stack and OPEN[found[stack[-1]][1]] == text:
                        partner[len(found)] = stack[-1]
                        partner[stack.pop()] = len(found)
                self.around.append(stack[-1] if stack and stack[-1] != len(found) else stack[-2] if len(stack) > 1 else None)
                found.append((m.start(), text))
            self.lexed = found, [t[0] for t in found], partner
        return self.lexed

    def in_comment(self, offset):
        self.tokens()
        i = bisect.bisect_right(self.comments, (offset, float("inf"))) - 1
        return i >= 0 and self.comments[i][0] <= offset < self.comments[i][1]

    def word(self, offset):
        found = re.compile(r"`[^`\n]+`|~?[\w$]+").match(self.text, offset)
        return found.group().strip("`") if found else ""

    def first(self, offset):
        """Line where the expression starts that ends with the name at `offset`."""
        tokens, starts, partner = self.tokens()
        i = bisect.bisect_right(starts, offset) - 1
        if i < 0 or starts[i] != offset:
            return self.line(offset)  # inside a string
        opened = self.around[i]
        while opened is not None and tokens[opened][1] != "[":  # import (a, b) and use a::{b, c}
            row = self.starts[self.line(tokens[opened][0]) - 1]
            if re.match(r"\s*(pub\S*\s+|export\s+)?(use|import|from)\b[^;=]*$", self.text[row:tokens[opened][0]]):
                return self.line(row)
            opened = self.around[opened]
        while i > 0:
            before = tokens[i - 1][1]
            if before in ("new", "@", "\\") or before == "New" and self.path.endswith(".vb"):
                i -= 1
                continue
            if before not in LINKS and not (self.lua and before == ":") or self.lua and before == "::":
                break
            i -= 1
            if self.path.endswith(".vb") and i and "\n" in (gap := self.text[tokens[i - 1][0]:tokens[i][0]]) and "_" not in gap[len(tokens[i - 1][1]):]:
                break  # `.name` of a With block
            j = i  # the operand in front of the dot
            while j > 0:
                text = tokens[j - 1][1]
                if text in CLOSE and j - 1 in partner:
                    j = partner[j - 1]
                    previous = tokens[j - 1] if j else (0, "")
                    if not (re.match(r"[\w`$\])}>]", previous[1]) and (self.line(previous[0]) == self.line(tokens[j][0]) or
                            tokens[j][1] == "{" and self.path.endswith(".cs"))):  # new Builder NEWLINE { Name = 1 }.Build()
                        break
                elif re.match(r"[\w`$\"']", text):
                    j -= 1
                    break
                elif text == ">" and (start := self.generic(j - 1)):
                    j = start  # Policy.Handle<Error>().Retry()
                elif text in "?!":
                    j -= 1
                else:
                    break
            if j == i:
                break
            i = j
        return self.line(tokens[i][0])

    def generic(self, close):
        """Index of the name or `::` in front of the type arguments that end at `close`."""
        tokens, depth = self.tokens()[0], 0
        for k in range(close, max(0, close - 200), -1):
            text = tokens[k][1]
            depth += (text == ">") - (text == "<")
            if not depth:
                return k - (tokens[k - 1][1] == "::") if re.match(r"[\w`]|::", tokens[k - 1][1]) else 0
            if not re.match(r"[\w`.,?&\[\]:*'()<>]|::|->", text):
                return 0
        return 0

    def ends(self, offset, name, called):
        """Offsets of `name` in the expression that starts at `offset`."""
        tokens, starts, partner = self.tokens()
        i, found, any_name = bisect.bisect_left(starts, offset), [], []
        while i < len(tokens):
            at, text = tokens[i]
            if text.strip("`") == name:
                any_name.append(at)
                if not called or i + 1 < len(tokens) and tokens[i + 1][1] in ("(", "{", "[", "<", '"'):
                    found.append(at)
                if not called:
                    break
            if text in OPEN and i in partner:
                i = partner[i] + 1
                continue
            if text in CLOSE or text in (";", ",", "=") or len(any_name) > 40:
                break
            i += 1
        return found or any_name or [offset]


class Rows:
    def __init__(self, repo):
        self.repo, self.sources, self.files, self.rows = repo, {}, set(), set()

    def source(self, path):
        if path not in self.sources:
            self.sources[path] = Source(self.repo, path)
        return self.sources[path]

    def exists(self, path):
        return os.path.isfile(os.path.join(self.repo, path))

    def use(self, path, first, line, column, name, targets, note=""):
        self.files.add(path)
        self.rows.add((path, min(first, line), line, column, name, tuple(sorted(set(targets), key=str)), note))

    def named(self, path, offset, targets, note="", name=None):
        source = self.source(path)
        if source.in_comment(offset):
            return
        self.use(path, source.first(offset), *source.place(offset), source.word(offset) if name is None else name, targets, note)

    def write(self, out):
        with open(out, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps({"files": sorted(self.files)}) + "\n")
            for row in sorted(self.rows, key=str):
                f.write(json.dumps(row) + "\n")
        print(len(self.files), "files", len(self.rows), "uses")


def jvm(rows, oracles):
    """Rows start where the expression starts. Several calls can start at one place."""
    for oracle in oracles:
        found, bound = collections.defaultdict(set), collections.defaultdict(set)
        with open(oracle, encoding="utf-8", newline="\n") as f:
            for row in f:
                path, kind, line, column, name, *target, known = row.rstrip("\r\n").split("\t")
                rows.files.add(path)
                if known == "1":
                    found[path, int(line), int(column), kind, name.strip("`")].add(tuple(target))
        for (path, line, column, kind, name), targets in found.items():
            source = rows.source(path)
            at = source.at(line, column) if kind == "import" else source.ends(source.at(line, column), name, kind == "call")[-1]
            place = source.place(at)
            if source.in_comment(at):
                continue
            for file, at, own in targets:
                if file:
                    there = rows.source(file)
                    rows.use(path, line, *place, name, [(file, *there.place(there.of_units(int(at), "utf-16")), own.strip("`"))])
                else:
                    rows.use(path, line, *place, name, [])


def clang(rows, oracles):
    with open(oracles[0], encoding="utf-8") as f:
        oracle = json.load(f)
    supers = oracle.get("supers", {})
    rows.files |= set(oracle["uses"]) | set(oracle["files"])

    def declared(key):
        path, offset = key.rsplit("@", 1)
        source = rows.source(path)
        at = source.of_units(int(offset), "bytes")
        name = source.word(at)
        if name == "operator" or not name:
            name = re.match(r"(?:operator\s*(?:\(\)|\[\]|[^\s(]+))?", source.text[at:at + 60]).group()
        if source.text[at:at + 1] in "-+":  # an Objective-C method
            name = ""
        return path, *source.place(at), name

    for path, here in oracle["uses"].items():
        source = rows.source(path)
        for offset, symbols in here.items():
            at = source.of_units(int(offset), "bytes")
            targets, notes, message = [], set(), None
            for symbol in symbols:
                if symbol.startswith("local receiver "):
                    message = symbol.split(" ", 3)[2:]
                elif symbol.startswith("local "):
                    notes.add("local")
                elif symbol.startswith("file "):
                    targets.append((symbol[5:], 1, 0, ""))
                elif symbol.startswith("external macro "):
                    notes.add("macro")
                elif symbol.startswith("external"):
                    pass
                elif symbol == "undefined %s@%s" % (path, offset):
                    continue  # a name in a template that clang cannot bind yet
                elif symbol.startswith("undefined "):
                    targets.append(declared(symbol[10:]))
                    notes.add("open")
                else:
                    targets.append(declared(symbol))
            if not targets and symbols == ["undefined %s@%s" % (path, offset)]:
                continue
            if source.text[at:at + 1] == "[":
                # The first part of the selector follows the receiver.
                tokens, starts, partner = source.tokens()
                i = bisect.bisect_left(starts, at) + 1
                i = partner.get(i, i) + 1
                selector = message[1] if message else ""
                if not targets and not selector:
                    continue  # clang does not know the method
                name = tokens[i][1] if i < len(tokens) and i - 1 < len(tokens) else ""
                chain, own = [], message and message[0]
                while own and own not in chain:
                    chain.append(own)
                    own = supers.get(own)
                # A property that is read as `a.b` has the place of its class.
                rows.use(path, source.line(at), *source.place(tokens[min(i, len(tokens) - 1)][0]), name, targets, " ".join(chain) + "|" + selector)
            elif re.match(r"#", source.text[at:at + 1]):
                rows.use(path, source.line(at), *source.place(at), "", targets, "include")
            else:
                rows.named(path, at, targets, "open" if "open" in notes else "local" if "local" in notes else "macro" if "macro" in notes else "")


def php(rows, oracles):
    with open(oracles[0], encoding="utf-8") as f:
        oracle = json.load(f)
    for path, offset, kind, name, contexts in oracle["sites"]:
        rows.files.add(path)
        targets = [t for c in contexts for t in c or ()]
        if targets:
            source = rows.source(path)
            at = source.of_units(offset, "bytes")
            # A qualified name ends with the name of the class.
            whole = re.compile(r"\\?[\w\\]*").match(source.text, at).group()
            last = at + whole.rfind("\\") + 1
            rows.named(path, last, [(p, line, None, own.split("\\")[-1]) for p, line, own in targets if p], name=name.split("\\")[-1])


def ruby(rows, oracles):
    """Calls are known by line. A method is known to lead to all that ran and what they override."""
    with open(oracles[0], encoding="utf-8") as f:
        oracle = json.load(f)
    for path, line, kind, name, contexts, above in oracle["calls"]:
        if not rows.exists(path):  # code from a string
            continue
        source = rows.source(path)
        if line > len(source.starts):  # code from a string with a made-up line
            continue
        targets = [(p, l, None, n) for c in contexts for p, l, n in c or () if p and rows.exists(p)]
        extra = [(p, l, None, n) for p, l, n in above if p and rows.exists(p)] if targets else []
        written = "new" if kind == "new" else name.rstrip("=")
        row = source.text[source.starts[line - 1]:source.starts[line] if line < len(source.starts) else None]
        spots = [m.start() for m in re.finditer(r"(?<![\w$])%s(?!\w)" % re.escape(written), row)]
        first = min([source.first(source.starts[line - 1] + s) for s in spots], default=line)
        rows.use(path, first, line, spots[0] if len(spots) == 1 else None, name, targets + extra)
    for path, offset, _, name, contexts, _ in oracle["consts"]:
        targets = [t for c in contexts for t in c or ()]
        if targets:
            rows.named(path, rows.source(path).of_units(offset, "bytes"), [(p, l, None, n) for p, l, n in targets if p], name=name)


def lsp(rows, oracles):
    """go/types and pyright. `call` and `expr` rows repeat an `id` row."""
    with open(oracles[0], encoding="utf-8") as f:
        for kind, path, line, column, name, targets in map(json.loads, f):
            rows.files.add(path)
            if kind not in ("id", "module") or not targets:
                continue
            inside = []
            for p, l, c, n in (t for t in targets if isinstance(t, list)):
                there = rows.source(p)
                # go/types counts bytes, pyright UTF-16 units.
                inside.append((p, l, c if there.ascii else there.at(l, c, "utf-8" if p.endswith(".go") else "utf-16-le") - there.starts[l - 1], n))
            source = rows.source(path)
            if kind == "module":
                rows.use(path, line, line, None, "", inside, "include")
            else:
                at = source.at(line, column, "utf-8")
                if source.text.startswith("\ufeff") and line == 1:
                    at += 1
                rows.named(path, at, inside, name=name)


def dotnet(rows, oracles):
    with open(oracles[0], encoding="utf-8") as f:
        oracle = json.load(f)
    for path, found in oracle.items():
        if not rows.exists(path):
            continue
        rows.files.add(path)
        for kind, line, column, name, definitions, symbol in found:
            here = [d for d in definitions if rows.exists(d[0])]
            if kind == "import":
                if path.endswith(".dart"):
                    rows.use(path, line, line, None, "", [(p, 1, 0, "") for p, _, _ in here], "include")
                continue
            if kind != "id":
                continue
            if path.endswith(".swift") and name != "Self" and re.match(r"\w", name):
                # The index also puts the members that fulfil a protocol at its name.
                own = symbol.split(" ", 1)[-1].split("(")[0].strip("`")
                if re.match(r"\w", own) and own != name:
                    continue
            targets = []
            for p, l, c in here:
                there = rows.source(p)
                at = there.at(l, c)
                at += there.text.startswith("\ufeff") and l == 1
                own = re.compile(r"[`@~\[]?([\w$]+(?:\.[\w$]+)*)").match(there.text, at)
                own = own.group(1) if own else there.text[at:at + 2].strip()
                targets.append((p, l, at - there.starts[l - 1], own if symbol.startswith("Namespace") else own.split(".")[0]))
            source = rows.source(path)
            at = source.at(line, column) + (source.text.startswith("\ufeff") and line == 1)
            note = "local" if re.match(r"(?i)local|parameter|label|range", symbol) else ""
            rows.named(path, at, targets, note, name=name)


def rust(rows, oracles):
    spec = importlib.util.spec_from_file_location("rust_audit", os.path.join(HERE, "../rust-audit/audit.py"))
    audit = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(audit)
    _, definitions, uses = audit.load_scip(rows.repo, oracles)
    types = collections.defaultdict(set)
    for symbol, places in definitions.items():
        if match := re.search(r"(\w+)`?#$", symbol):
            types[match[1]] |= places
    word = re.compile(r"(r#)?(\w+)")
    for path, here in uses.items():
        rows.files.add(path)
        source = rows.source(path)
        for offset, symbols in here.items():
            targets, local = [], False
            for symbol in symbols:
                local |= " local " in symbol or symbol.startswith("local")
                for file, at in definitions[symbol]:
                    there = rows.source(file)
                    own = word.match(there.text, at)
                    # A module is defined by its whole file, a type `Self` by an impl block.
                    if symbol.endswith("/") and not re.search(r"\bmod\s+$", there.text[max(0, at - 20):at]):
                        targets.append((file, 1, 0, ""))
                    elif own and own.group(2) not in ("impl", "unsafe"):
                        targets.append((file, *there.place(at), own.group(2)))
                if match := re.search(r"impl#\[`?(\w+)", symbol) if source.word(offset) == "Self" else None:
                    places = types[match[1]]
                    if len({p for p, _ in places} & {path}) == 1:
                        places = {p for p in places if p[0] == path}
                    targets += [(p, *rows.source(p).place(at), match[1]) for p, at in places]
            if source.word(offset) == "Self" and not targets:
                continue
            rows.named(path, offset, targets, "local" if local else "", name=source.word(offset).removeprefix("r#"))


# Comments and texts of Lean, or a name.
LEAN = re.compile(r"/-(?:[^-/]|-(?!/)|/(?!-)|/-(?:[^-]|-(?!/))*-/)*-/|--[^\n]*|r?\"(?:\\\\.|[^\"\\\\])*\"|((?:«[^»\n]*»|[^\W\d][\w'!?₀-₉]*)(?:\.(?:«[^»\n]*»|[^\W\d][\w'!?₀-₉]*))*)", re.S)


def closing(text, at, pair="()"):
    """Where the bracket at a place ends."""
    depth = 0
    for i in range(at, len(text)):
        depth += (text[i] == pair[0]) - (text[i] == pair[1])
        if not depth:
            return i
    return len(text)


def lean(rows, oracles):
    """References that the Lean compiler writes next to each module. A module is found by the end of its path."""
    paths, modules = collections.defaultdict(list), {}
    for folder, folders, names in os.walk(rows.repo):
        folders[:] = [f for f in folders if not f.startswith(".")]
        for name in names:
            if name.endswith(".lean"):
                path = os.path.relpath(os.path.join(folder, name), rows.repo).replace(os.sep, "/")
                paths[name].append(path)
    for oracle in oracles:
        for folder, _, names in os.walk(oracle):
            for name in names:
                if not name.endswith(".ilean"):
                    continue
                with open(os.path.join(folder, name), encoding="utf-8") as f:
                    data = json.load(f)
                if data["version"] == 5:
                    # Up to 4.36 the names are JSON, and those of locals have no `c`.
                    named = [(json.loads(key).get("c"), use) for key, use in data["references"].items()]
                    data["references"] = [x for key, use in named if key for x in ([0, key["m"], key["n"]], use)]
                elif data["version"] != 6:
                    sys.exit("unknown version of " + name)
                end = data["module"].replace(".", "/") + ".lean"
                found = [p for p in paths[end.split("/")[-1]] if p == end or p.endswith("/" + end)]
                if found:
                    modules[data["module"]] = min(found, key=len), data
    plain = lambda name: re.sub(r"^_private\..*?\.0\.", "", name)
    last = re.compile(r"(?:«[^»]*»|[^.«»])+$")

    keyword = re.compile(r"\b(?:theorem|lemma|def|abbrev|instance|structure|class|alias|opaque|axiom|inductive)\s+([^\s:({\[]*[\w'!?»])")

    @functools.cache
    def declared(module, name, place):
        path, _ = modules[module]
        source = rows.source(path)
        at, end = source.at(place[0] + 1, place[1]), source.at(place[2] + 1, place[3])
        written = last.search(source.text[at:end])
        own = last.search(plain(name)).group().strip("«»")
        if written and re.match(r"[\w«]", written.group()):
            at += written.start()
            # The constructor of a structure stands at the name of the structure.
            if own != written.group().strip("«»") and re.search(r"\b(structure|class|inductive)\s+(\w|[.«»])*$", source.text[max(0, at - 200):at]):
                own = written.group().strip("«»")
        # `@[to_additive]` makes a second declaration, which stands at the attribute of the first.
        opens = source.text.rfind("@[", max(0, at - 3000), at)
        if opens >= 0 and at - opens < closing(source.text[opens:at + 3000], 1, "[]"):
            first = keyword.search(source.text, at, at + 3000)
            if first and "\n\n" not in source.text[at:first.start()]:
                at = first.start(1) + last.search(first[1]).start()
                own = last.search(first[1]).group().strip("«»")
        return path, *source.place(at), own

    # For the token of some notations, such as `𝓝`, the compiler names no constant in any file. A
    # row with the name behind the notation says that a link from there cannot be judged.
    notations, silent, spoken = {}, [], set()
    for path in {path for path, _ in modules.values()}:
        for token, name in re.findall(r'\bnotation3?\s*(?::\w+\s*)?"\s*([^"\s]+)\s*"\s*=>\s*@?([\w.]+)[ \t]*(?:--.*)?$', rows.source(path).text, re.M):
            notations[token] = name.split(".")[-1]
    for module, (path, data) in modules.items():
        rows.files.add(path)
        source, references = rows.source(path), data["references"]
        docs = [(m.start(), m.end()) for m in re.finditer(r"/--.*?-/", source.text, re.S)]
        # The names in declarations are no uses either.
        known = {(row + 1, column) for places in data["decls"].values() for row, column in [places[4:6]]}
        for place in [v["definition"] for v in references[1::2] if v["definition"]] + [v[4:8] for v in data["decls"].values()]:
            at, end = source.at(place[0] + 1, place[1]), source.at(place[2] + 1, place[3])
            known |= {source.place(at + m.start()) for m in re.finditer(r"[^.«»]+", source.text[at:end])}
        for key, found in zip(references[::2], references[1::2]):
            local, home, name = key[0] == 1, key[1], str(key[2])
            targets = []
            if local:
                targets = [(path, *source.place(source.at(found["definition"][0] + 1, found["definition"][1])), "")] if found["definition"] else []
            elif home in modules:
                other = modules[home][1]
                if not hasattr(rows, "places"):
                    rows.places = {}
                if home not in rows.places:
                    r = other["references"]
                    rows.places[home] = {k[2]: v["definition"] for k, v in zip(r[::2], r[1::2]) if k[0] == 0 and k[1] == home and v["definition"]}
                    for k, v in other["decls"].items():
                        rows.places[home].setdefault(k, v[4:8])
                place = rows.places[home].get(name)
                if not place:
                    # `T.mk`, `T.rec`, `f.eq_1` and such, which the compiler makes for a declaration.
                    # `T.ext_iff` and `f_assoc` come from the theorem without the end of the name.
                    short = re.sub(r"_(iff|assoc)$", "", name)
                    name = short if short != name and rows.places[home].get(short) else name.rpartition(".")[0]
                    place = rows.places[home].get(name)
                    if not place:
                        # `f.induct` is made by the first module that uses it.
                        if not hasattr(rows, "everywhere"):
                            rows.everywhere = collections.defaultdict(list)
                            for at, (_, every) in modules.items():
                                for k in every["decls"]:
                                    rows.everywhere[k].append(at)
                        if len(rows.everywhere.get(name, ())) == 1:
                            home = rows.everywhere[name][0]
                            place = modules[home][1]["decls"][name][4:8]
                if place:
                    targets = [declared(home, name, tuple(place[:4]))]
            for use in found["usages"]:
                at, end = source.at(use[0] + 1, use[1]), source.at(use[2] + 1, use[3])
                if any(a <= at < b for a, b in docs[max(0, bisect.bisect(docs, (at,)) - 1):][:1]):
                    continue  # `{cite "key"}` in a comment
                text = source.text[at:end]
                written = last.search(text)
                if written:
                    at += written.start()
                line, column = source.place(at)
                known.add((line, column))
                if text in notations and targets:
                    spoken.add(text)
                rows.use(path, line, line, column, (written.group() if written else text).strip("«»"), targets, "local" if local else "")
        # The compiler lists every constant that it finds in a name, but no variables. So a name without
        # a constant is a variable, a word of a tactic or a namespace, and a link from it is wrong. In
        # a quotation and in the few commands that only define syntax it says nothing.
        quoted = [(m.start(), at) for m in re.finditer(r"`\(", source.text) for at in [closing(source.text, m.end() - 1)]]
        for m in LEAN.finditer(source.text):
            if not m[1] or any(a <= m.start() < b for a, b in quoted):
                continue
            line = source.line(m.start())
            if m[1] in notations and source.place(m.start(1)) not in known:
                silent.append((m[1], path, line, source.place(m.start(1))[1]))
            if re.match(r"\s*(local |scoped )*(open|export|namespace|end|section|syntax|macro|macro_rules|elab|notation3?|infix[lr]?|prefix|postfix|attribute|@\[|deriving)\b", source.text[source.starts[line - 1]:m.end()] + " "):
                continue
            for part in re.finditer(r"«[^»]*»|[^.«»]+", m[1]):
                place = source.place(m.start(1) + part.start())
                if place not in known:
                    rows.use(path, line, *place, part.group().strip("«»"), [], "local")
        # An import is a link to a file.
        for number, row in enumerate(source.text.split("\n"), 1):
            if match := re.match(r"\s*(?:public\s+)?(?:meta\s+)?import\s+(?:all\s+)?([\w.«»]+)", row):
                name = match[1].replace("«", "").replace("»", "")
                if name in modules or any(p == name.replace(".", "/") + ".lean" for p in paths[name.split(".")[-1] + ".lean"]):
                    file = modules[name][0] if name in modules else name.replace(".", "/") + ".lean"
                    rows.use(path, number, number, match.start(1), name.split(".")[-1], [(file, 1, 0, "")], "include")
    for token, path, line, column in silent:
        if token not in spoken:
            rows.use(path, line, line, column, notations[token], [], "silent")


def haskell(rows, oracles):
    """Rows of haskell/Dump.hs. A name counts only if it is written at the place that GHC gives, so
    that what `deriving`, `C{..}` or Template Haskell made does not count."""
    folders, modules, named, uses = {}, {}, collections.defaultdict(set), []
    for base, inner, files in os.walk(rows.repo):
        inner[:] = [d for d in inner if not d.startswith(".")]
        folders.update((f[:-6], os.path.relpath(base, rows.repo).replace("\\", "/")) for f in files if f.endswith(".cabal"))
    for oracle in oracles:
        with open(oracle, encoding="utf-8", newline="\n") as f:
            for row in f:
                kind, *row = row.rstrip("\n").split("\t")
                if kind == "F":
                    package = re.search(r"/ghc-[\d.]+/(.+?)-[\d.]+/", row[0])[1]
                    path = os.path.normpath(os.path.join(folders.get(package, "."), row[1])).replace("\\", "/")
                    own = rows.exists(path) and path or None
                    if own:
                        rows.files.add(own)
                        modules[row[2], row[3]] = own
                        named[row[3]].add(own)
                    unit = row[2]
                elif own:
                    uses.append((own, unit, tuple(row[:4]), set(row[4].split(",")), row[5], row[6:]))

    word = lambda name: re.compile((r"(?<![\w'])%s(?![\w'])" if re.match(r"\w", name) else r"(?<![!#$%%&*+./<=>?@\\^|~:-])%s(?![!#$%%&*+./<=>?@\\^|~:-])") % re.escape(name))
    real = {"Use", "Import", "Hiding", "Export", "Record"}
    known = {}

    def written(path, name, span):
        """Offset of a name inside of a place."""
        key = path, name, span
        if key not in known:
            source = rows.source(path)
            line, column, last, end = map(int, span)
            known[key] = None
            if 0 < last <= len(source.starts):
                start, stop = source.starts[line - 1] + column - 1, source.starts[last - 1] + end - 1
                # The place of a data family ends before its name.
                stop = source.starts[min(last, len(source.starts) - 1)] if source.text[start:stop] == "data family" else stop
                found = word(name).search(source.text, start, stop)
                known[key] = found and found.start()
        return known[key]

    def declared(path, name, span):
        at = written(path, name, span)
        return [] if at is None else [(path, *rows.source(path).place(at), name)]

    # The fields that `C{..}` binds, by its place.
    spread, functions, places = collections.defaultdict(set), set(), collections.defaultdict(set)
    for path, unit, span, contexts, kind, more in uses:
        # GHC gives no place for a name of another package, so it comes from the module that has it.
        if kind == "E" and more[4] != "-":
            places[tuple(more[:4])].add(tuple(more[5:]))
    for path, unit, span, contexts, kind, more in uses:
        if kind == "M":
            continue
        _, name, *home = more
        all_places = places[tuple(more[:4])]
        if kind == "E" and "Record" in contexts and tuple(home[:2]) in modules:
            spread[path, span, name].update(declared(modules[tuple(home[:2])], name, tuple(home[3:]) if home[2] != "-" or len(all_places) != 1 else [*all_places][0]))
        if kind == "I" and "Bind" in contexts:
            functions.add((path, name, tuple(home[3:])))
    for path, unit, span, contexts, kind, more in uses:
        if kind == "M":
            space = more[0]
            if contexts & {"Import", "Export"}:
                at = written(path, space, span)
                there = modules.get((unit, space)) or len(named[space]) == 1 and [*named[space]][0]
                if at is None or not there and "Export" in contexts:
                    continue
                place = re.search(r"^module\s+%s(?![\w.'])" % re.escape(space), rows.source(there).text, re.M) if there else None
                rows.use(path, int(span[0]), *rows.source(path).place(at), space, [(there, *rows.source(there).place(place.start()), space)] if place else [])
            continue
        _, name, unit_of, module, _, *home = more
        home = tuple(home)
        contexts = contexts - {"Evidence", "TyVar", "-"}
        at = contexts and written(path, name, span)
        text = rows.source(path).text
        if at is None or not contexts or text.rfind("{-#", 0, at) > text.rfind("#-}", 0, at):
            continue
        place, note = rows.source(path).place(at), ""
        if kind == "E":
            there = modules.get((unit_of, module))
            if more[4] == "-" and there:
                # Records of a module can share the name of a field.
                known_places = places[tuple(more[:4])]
                home = [*known_places][0] if len(known_places) == 1 else home
                contexts = contexts if len(known_places) < 2 else set()
            targets = declared(there, name, home) if there else []
            if not contexts & real or re.match(r"infix[lr]?\b", rows.source(path).row(int(span[0])).strip()):
                note = "implements" if targets and there + home[0] != path + span[0] and "Instance" in contexts else "silent"
        elif text[slice(*(rows.source(path).starts[int(home[i]) - 1] + int(home[i + 1]) - 1 for i in (0, 2)))] == "..":
            targets = [*spread[path, home, name]]
        elif (path, name, home) in functions:
            targets = declared(path, name, home)
            note = "" if contexts & real else "silent"
        else:
            targets, note = [], "local"
        rows.use(path, int(span[0]), *place, name, [] if note == "silent" else targets, note)


def elixir(rows, oracles):
    """Rows of elixir/trace.exs. A place is kept only if the name is written there, so that what a
    macro made does not count."""
    events, places, behaviours = [], {}, collections.defaultdict(set)
    written = lambda path, line, name: rows.exists(path) and re.search(r"(?<![\w@.])%s(?![\w?!])" % re.escape(name), rows.source(path).row(line))
    for oracle in oracles:
        with open(oracle, encoding="utf-8") as f:
            for kind, *row in map(json.loads, f):
                if kind == "behaviour":
                    behaviours[row[0]].add(row[1])
                elif kind in ("module", "def", "type", "callback"):
                    path, line, module, *own = row
                    if line and rows.exists(path):
                        rows.files.add(path)
                        places[(kind, module, *own)] = path, line
                else:
                    events.append((kind, *row))

    def target(kind, module, name, arity):
        """A declaration that is written in the project."""
        # The functions of a protocol are its callbacks.
        found = [places.get((k, module, name, arity)) for k in ((kind, "def") if kind == "callback" else (kind,))]
        return [(*place, None, name) for place in found if place and written(*place, name)]

    def whole(module, struct=False):
        found = [(*places["module", module], None, module.split(".")[-1])] if ("module", module) in places else []
        own = places.get(("def", module, "__struct__", 0))
        return found + ([(*own, None, module.split(".")[-1])] if found and struct and own else [])

    word = re.compile(r"\s*\.?\s*([A-Za-z_]\w*[?!]?|[^\s\w]+)")
    names = re.compile(r"(?:__MODULE__|[A-Z]\w*)(?:\s*\.\s*[A-Z]\w*)*")
    fronts, spots = [], {}
    for kind, path, line, column, module, name, arity in events:
        if not line or not rows.exists(path):
            continue
        source = rows.source(path)
        rows.files.add(path)
        if line > len(source.starts):
            continue
        if kind == "struct":
            # `%Name{}` is an alias as well.
            own = source.row(line).find("%__MODULE__") + 1
            if own and whole(module, True):
                rows.use(path, line, line, own, module.split(".")[-1], whole(module, True))
            continue
        if not column:
            # `defdelegate` is a macro, and its line names the function.
            if kind.startswith("remote") and source.row(line).lstrip().startswith("defdelegate") and target("def", module, name, arity):
                rows.use(path, line, line, None, name, target("def", module, name, arity))
            continue
        at = source.starts[line - 1] + column - 1
        if kind in ("alias", "import", "require"):
            # The event stands at the keyword, also for `alias A.{B, C}`.
            head = re.compile(r"(?:alias|import|require|use)[\s(]+(%s)?\s*(\.\s*\{[^}]*\})?" % names.pattern).match(source.text, at)
            if not head:
                continue
            parts = [m for m in names.finditer(source.text, head.start(2), head.end(2))] if head[2] else [head]
            for part in parts:
                text, start = (part[1], part.start(1)) if part is head else (part[0], part.start())
                if text and (len(parts) == 1 or module.endswith("." + re.sub(r"\s", "", text))):
                    row, col = source.place(start)
                    rows.use(path, line, row, col, module.split(".")[-1], whole(module))
            continue
        if kind == "alias_reference":
            found = names.match(source.text, at)
            if found:
                fronts.append((path, line, source.place(at)[1], module, found.end(), source.text[max(0, at - 1):at] == "%"))
            continue
        found = word.match(source.text, at)
        if kind == "type_use":
            own = target("type", module, name, arity)
        else:
            own = target("def", module, name, arity)
        sigil = name.startswith("sigil_") and source.text[at] == "~"
        if not sigil and not (found and (found[1] == name or not name[0].isalpha() and found[1].startswith(name))):
            continue
        row, col = source.place(at if sigil else found.start(1))
        spots[path, row, col] = bool(own)
        rows.use(path, row, row, col, name, own)
    for path, line, column, module, end, struct in fronts:
        source = rows.source(path)
        after = re.compile(r"\s*\.\s*(?=[a-z_])").match(source.text, end)
        front = after and spots.get((path, *source.place(after.end())))
        rows.use(path, line, line, column, module.split(".")[-1], whole(module, struct), "front" if front else "")
    for (kind, module, *own), (path, line) in list(places.items()):
        if kind == "def" and written(path, line, own[0]):
            found = [t for b in behaviours[module] for t in target("callback", b, *own)]
            if found:
                rows.use(path, line, line, None, own[0], found, "implements")


def lua(rows, oracles):
    """Rows of lua/ask.py, from lua-language-server or luau-lsp."""
    value = re.compile(r"function\s+(?:[\w.]+[.:])?(\w+)")
    kind_of = re.compile(r"(?:export\s+)?type\s+(?:function\s+)?(\w+)")
    before = re.compile(r"(\w+)\s*=\s*$")
    # A field or variable that only gives another name to a value, such as `parse = parser.parse`.
    second = re.compile(r"(\w+)\s*(?::[^=\n]*)?=\s*(?:require\s*\([^()\n]*\)\s*\.\s*)?(?:\w+\s*\.\s*)*(\w+)\s*(?=[,;}]|\n(?!\s*[.:(\[+*/%^<>=~]|\s*(?:and|or)\b))")
    # What a module returns has no name.
    whole_module = re.compile(r"\w+\s*=\s*require\b[^\n]*\)\s*(?=\n)")
    bare = re.compile(r"\w+\s*(?::[^=\n]*|,[\w\s,]*)?(?=\n)")
    variable = re.compile(r"\s*local\s+[\w\s,]*$")
    several = re.compile(r"local\s[^=]*,\s*$")
    with open(oracles[0], encoding="utf-8") as f:
        asked = [json.loads(row) for row in f]
        places = {(path, line, column): targets for kind, path, line, column, _, targets in asked if kind == "id"}
        bodies, changed = collections.defaultdict(set), collections.defaultdict(set)
        for kind, path, line, column, word, targets in asked:
            source = rows.source(path)
            at = source.at(line, column)
            if kind == "id" and re.search(r"(?<!local )function\s+$", source.text[max(0, at - 40):at]) and re.match(r"\w+\s*[(<]", source.text[at:at + 200]):
                for target in targets:
                    if target and target[0] == path and tuple(target[1:3]) != (line, column):
                        bodies[tuple(target[:3])].add((path, line, column, word))
            elif kind == "id" and re.match(r"\w+\s*=(?!=)", source.text[at:at + 200]):
                for target in targets:
                    if target and target[:3] != [path, line, column]:
                        changed[tuple(target[:3])].add((path, line, column, word) if not re.search(r",\s*$", source.row(line)[:at - source.starts[line - 1]]) else ())

        def follow(target):
            """The functions behind another name, by the answers of the same server. None if it cannot tell."""
            for _ in range(5):
                file, row, col, name = target
                there = rows.source(file)
                if row > len(there.starts):
                    break
                spot = there.at(row, col)
                if (file, row, col) in bodies:
                    return [list(body) for body in bodies[file, row, col]]
                front = there.row(row)[:spot - there.starts[row - 1]]
                later = changed.get((file, row, col), ()) if variable.match(front) else ()
                if len(later) == 1 and () not in later and bare.match(there.text, spot):
                    target = list(*later)
                    continue
                if several.search(front) or later:
                    break
                if whole_module.match(there.text, spot):
                    return [None]
                found = second.match(there.text, spot)
                if not found:
                    break
                at, start = there.place(found.start(2))
                units = len(there.row(at)[:start].encode("utf-16-le", "surrogatepass")) // 2
                own = [t for t in places.get((file, at, units), ()) if t]
                if not own:
                    return [None]
                if len(own) != 1 or own[0][:3] == [file, row, col]:
                    break
                target = own[0]
            return [target]

        for kind, path, line, column, word, targets in asked:
            if kind == "id":
                behind = [t for target in targets if target for t in follow(target)]
                if None in behind:
                    rows.named(path, rows.source(path).at(line, column), [], "silent", name=word)
                    continue
                targets = behind + [t for t in targets if not t]
            if kind == "module" and word.startswith(("./", "../")) and targets == [None]:
                continue  # luau-lsp has no file for it
            if word == "self" or word == "require" and None in targets:
                continue  # a parameter, and a function of Lua that a file also sets
            source = rows.source(path)
            at = source.at(line, column)
            inside, whole, lost = [], False, False
            for target in targets:
                if not target:
                    continue
                file, row, col, name = target
                there = rows.source(file)
                spot = there.at(row, col)
                if kind == "module" or name != word and (row, col) == (1, 0) and file != path and "require" in source.row(line):
                    inside.append((file, 1, 0, ""))
                    whole = True
                    continue
                if name == "function":
                    # The place of a value. Its name stands behind the word or in front of it.
                    found = value.match(there.text, spot)
                    front = before.search(there.row(row)[:spot - there.starts[row - 1]])
                    if path.endswith(".luau") and (not found or found[1] != word):
                        # luau-lsp gives a place in another file than it means.
                        lost = True
                        continue
                    if found:
                        spot = found.start(1)
                    elif front:
                        spot = there.starts[row - 1] + front.start(1)
                    else:
                        continue
                    row, col = there.place(spot)
                    name = found[1] if found else front[1]
                elif name != word and path.endswith(".luau") and (head := re.match(r"(?:local\s+)?function\s+[\w.]+[.:](\w+)", there.row(row))) and col < head.end():
                    # luau-lsp can give the start of the whole name.
                    row, col, name = row, head.start(1), head[1]
                elif name != word and re.match(r"\s*(?:export\s+)?type\s+$", there.row(row)[:col]):
                    lost = True  # luau-lsp gives the place of a type in another file
                    continue
                elif not name:
                    # lua-language-server gives the type that an alias stands for.
                    alias = re.match(r"\s*---\s*@alias\s+(%s)" % re.escape(word), there.row(row))
                    if not alias:
                        lost = lost or path.endswith(".luau")
                        continue
                    row, col, name = row, alias.start(1), word
                elif name in ("export", "type"):
                    if found := kind_of.match(there.text, spot):
                        row, col = there.place(found.start(1))
                        name = found[1]
                elif kind == "doc" and there.text.startswith(word, spot):
                    name = word
                inside.append((file, row, col if there.ascii else spot - there.starts[row - 1] if name == target[3] else col, name))
            if lost and not whole:
                continue
            if whole:
                inside = [t for t in inside if not t[3]]
                rows.use(path, line, line, None if kind == "module" else at - source.starts[line - 1], "", inside, "include")
            elif kind == "doc":
                rows.use(path, line, line, at - source.starts[line - 1], word, inside)
            elif kind == "module":
                rows.use(path, line, line, None, "", [], "include")
            else:
                rows.named(path, at, inside, name=word)


def shell(rows, oracles):
    """Rows of powershell/judge.ps1, bash/calls.py and perl/rows.py: places, a name and its declarations."""
    for oracle in oracles:
        with open(oracle, encoding="utf-8") as f:
            for row in map(json.loads, f):
                rows.files.add(row[0])
                if len(row) > 1:
                    path, line, column, name, targets, note = row
                    whole = note == "include"
                    rows.use(path, line, line, column, name, [(t[0], 1 if whole else t[1], None, "" if whole else name if len(t) < 3 else t[2]) for t in targets], note or "")


powershell = bash = perl = shell


def elisp(rows, oracles):
    """Rows of elisp/judge.el. Emacs says which file defines a name when a file and all that it
    requires are loaded. A name that is unknown then means the only definition of the project.
    A quoted name counts if functions and variables of that name are at one place."""
    places, uses = collections.defaultdict(lambda: collections.defaultdict(list)), []
    for oracle in oracles:
        with open(oracle, encoding="utf-8") as f:
            for row in map(json.loads, f):
                if isinstance(row, dict):
                    path = row["file"]
                    if row["ok"]:
                        rows.files.add(path)
                elif row[0] == "def":
                    places[row[1], row[2]][path].append(row[3])
                else:
                    uses.append((path, *row[1:]))

    def at(space, name, path):
        """Where a file defines a name. A generic function comes before its methods."""
        if space == "function":
            for kind in ("generic", "method"):
                if path in places.get((kind, name), ()):
                    return [(path, line, None, name) for line in places[kind, name][path]]
        if space == "function" and path in places.get(("type", name), ()):
            space = "type"  # the class makes the function
        lines = set(places.get((space, name), {}).get(path, ()))
        lines = lines - {None} or lines  # a macro made it
        return [(path, line, None, "" if space == "feature" else name) for line in lines]

    def only(space, name):
        files = set(places.get((space, name), ()))
        if space == "function":
            files = set(places.get(("generic", name), ())) or files | set(places.get(("method", name), ()))
        return at(space, name, *files) if len(files) == 1 else []

    own = {use[:3] for use in uses if use[6] == "method"}  # the name in a definition is no use
    for path, line, column, name, space, file, note in uses:
        if (path, line, column) in own and note != "method":
            continue
        if space == "feature":
            found = [(file, 1, None, "")] if file else [(f, 1, None, "") for f in places.get((space, name), ())] if file is None else []
            if len(found) == 1 and found[0][0] != path or file is False:
                rows.use(path, line, line, column, name, found, "include")
        elif note == "method":
            files = places.get(("generic", name), {})
            if len(files) == 1:
                rows.use(path, line, line, column, name, at("generic", name, *files), "")
        elif note == "quoted":
            found = [only(s, name) for s in ("function", "variable", "type", "face", "group")]
            found = {tuple(f[0][:2]): f for f in found if f}
            targets = next(iter(found.values())) if len(found) == 1 else []
            rows.use(path, line, line, column, name, targets, "quoted" if targets else "silent")
        elif note == "local" or file is False:
            rows.use(path, line, line, column, name, [], note)
        elif targets := (at(space, name, file) if file else only(space, name)):
            rows.use(path, line, line, column, name, targets, "")


if __name__ == "__main__":
    kind, repo, out, *oracles = sys.argv[1:]
    table = Rows(repo)
    globals()[kind](table, oracles)
    table.write(out)
