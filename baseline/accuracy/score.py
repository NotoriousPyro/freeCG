# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Score the graphs of freeCG, SpannerCG and CodeGraph against a compiler by one rule.

python baseline/accuracy/score.py LANGUAGE REPO ROWS.jsonl TOOL=GRAPH.sqlite... [--out F] [--list TOOL/STATE] [--limit N] [--grep RE]
    [--judged F]

ROWS.jsonl comes from neutral.py or `ts-audit/audit.cjs --dump`. README.md beside this
file has the rule in full. In short, a link is a (file, line of the use, target
declaration). Its kind, column, written name and source are ignored.

  found    share of the compiler's links into the project that the graph has
  correct  share of the graph's links that the compiler confirms, of those it can judge

STATE for --list is wrong, missed, unjudged or confirmed.
"""
import argparse, bisect, collections, json, os, random, re, sqlite3, sys

EXTENSIONS = {"java": ".java", "kotlin": ".kt .kts", "scala": ".scala .sc", "c": ".c .h", "cpp": ".c .h .cc .cpp .cxx .hh .hpp .hxx .inl .ipp",
              "objc": ".m .mm .h .c", "php": ".php", "ruby": ".rb", "go": ".go", "python": ".py .pyw", "notebook": ".ipynb", "csharp": ".cs", "vbnet": ".vb", "dart": ".dart",
              "swift": ".swift", "rust": ".rs", "lean": ".lean", "elixir": ".ex .exs", "haskell": ".hs .lhs", "lua": ".lua .luau", "powershell": ".ps1 .psm1 .psd1", "bash": ".sh .bash .bats", "elisp": ".el", "perl": ".pl .pm .t .psgi", "typescript": ".ts .tsx .js .jsx .mts .cts .mjs .cjs"}
TYPES = {"class", "struct", "interface", "enum", "trait", "type_alias", "protocol", "union", "component", "module"}
CALLS = {"function", "method"}
WHOLE = {"file", "module", "namespace"}
NO_DECLARATION = {"import", "route", "export"}
IMPORTS = re.compile(r"\s*(pub(\(.*?\))?\s+)?(import|from|use|using|extern crate|#\s*(include|import)|@import|require(_once|_relative)?|export\b.*\bfrom|Imports)\b")
CONSTRUCTORS = {"init", "__init__", "__construct", "constructor", "initialize", "<init>", "this", ".ctor", "new"}


LANGUAGE = ""
ANY_CASE = ("php", "vbnet", "powershell")
HASKELL = r"(?<![!#$%%&*+./<=>?@\\^|~:-])%s(?![!#$%%&*+./<=>?@\\^|~:-])", r"(?<!\w)(?<!\w')%s(?![\w'])"  # operators and words
SHELLS = ("powershell", "bash")  # a name can have a hyphen
ELISP = r"(?<![^\s\"';()\[\]`,#@])%s(?![^\s\"';()\[\]`,#])"


def covers(language, path):
    """Whether a file can be of the language. A script of a shell or of Perl needs no extension."""
    return path.endswith(tuple(EXTENSIONS[language].split())) or language in ("bash", "perl") and "." not in path.rsplit("/", 1)[-1]


def bare(name):
    """The last part of a name without type arguments, quotes or selector parts."""
    if LANGUAGE == "haskell":  # operators and modules have dots
        return name
    if LANGUAGE == "elixir":  # `get` and `get!` are two functions
        return name.split(".")[-1] if name[:1].isupper() else name
    if LANGUAGE in ("bash", "elisp"):
        return name
    if LANGUAGE in ANY_CASE:
        name = name.lower()  # PHP finds classes and methods in any letter case
    if LANGUAGE == "vbnet":
        name = re.sub(r"(?<=\w)[%&@!#$]$", "", name).replace("[", "").replace("]", "")  # `count%` and `[Stop]`
    if LANGUAGE == "ruby" and re.fullmatch(r".*\w=", name):
        name = name[:-1]  # `def a=(value)` is used as `a = 1`
    while (short := re.sub(r"<[^<>]*>", "", name)) != name and not name.startswith("operator"):
        name = short
    if name.startswith("operator"):
        return name.replace(" ", "")
    if own := re.match(r"\(\s*[*^]?\s*(\w+)", name):  # typedef int (*name)(void);
        return own.group(1)
    return re.split(r"::|\.|#", name.strip("`"))[-1].split(":")[0].strip("`@?! ")


def blank(rows, annotations=False):
    """Lines without comments and plain strings. Strings with code in them stay."""
    if LANGUAGE == "vbnet":
        text = re.sub(r"""(\$"(?:""|[^"\n])*")|"(?:""|[^"\n])*"|'[^\n]*""", lambda m: m[1] or " " * len(m[0]), "\n".join(rows))
        return ["" if annotations and re.match(r"\s*<", row) and not re.search(r"\b(class|sub|function)\b", row, re.I) else row for row in text.split("\n")]
    pattern = r'"(?:\\[^(]|[^"\\\n{$])*"|/\*.*?\*/|//[^\n]*'
    if LANGUAGE in ("php", "python", "notebook", "ruby", "typescript", "dart"):
        # PHP calls functions by quoted names, so 'name' stays there.
        pattern = (r"'(?!\w+')" if LANGUAGE == "php" else "'") + r"(?:\\.|[^'\\\n{$])*'|" + pattern
    if LANGUAGE == "haskell":
        pattern = r'''"(?:\\.|[^"\\\n])*"|'"'|\{-.*?-\}|(?<![!#$%&*+./<=>?@\\^|~:-])--+(?![!#$%&*+./<=>?@\\^|~:-])[^\n]*'''
    if LANGUAGE == "elixir":
        pattern = r'"(?:\\.|[^"\\\n{])*"|(?<![\w"])#(?!\{)[^\n]*'
    if LANGUAGE == "lua":  # names in annotations count
        pattern = r"""--(?!\[\[@as)\[(=*)\[.*?\]\1\]|(?<!-)--(?!-\s*[@|]|\[\[@as)[^\n]*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'"""
    if LANGUAGE == "powershell":
        pattern = r"<#.*?#>|(?<![\w`$])#[^\n]*"
    if LANGUAGE == "elisp":
        pattern = r'\?\\?.|"(?:\\.|[^"\\])*"|;[^\n]*'
    elif LANGUAGE == "perl":
        pattern = r"(?<![\w$\\{&])#[^\n]*"
    if LANGUAGE == "bash":
        pattern = r"(?<![\w$\\{])#[^\n]*"
    text = re.sub(pattern, lambda m: re.sub(r"[^\n]", " ", m.group()), "\n".join(rows), flags=re.S)
    return ["" if annotations and re.match(r"\s*(@|#\[|\*|/\*)", row) and not re.search(r"\b(class|def|func|fun|void)\b", row) else row
            for row in text.split("\n")]


def owner(node):
    """The type that a member belongs to, by its qualified name."""
    parts = re.split(r"::|\.|#", node[5] or "")
    return bare(parts[-2]) if len(parts) > 1 else None


class Graph:
    def __init__(self, path, language, text):
        self.text = text
        db = sqlite3.connect("file:%s?mode=ro" % path.replace("\\", "/"), uri=True)
        self.nodes, self.language = {}, language
        self.within, self.files = collections.defaultdict(list), {}
        for id, kind, name, file, first, last, whole, column in db.execute("SELECT id,kind,name,file_path,start_line,end_line,qualified_name,start_column FROM nodes"):
            self.nodes[id] = kind, name, file, first, last, whole
            if kind == "file":
                self.files[file] = id
            elif kind not in NO_DECLARATION:
                self.within[file, bare(name)].append((first, last, kind, id, column))
        extensions = tuple(EXTENSIONS[language].split())
        self.links, self.synthetic, self.own, self.inherits = set(), 0, 0, set()
        for source, target, kind, line, provenance, meta in db.execute("SELECT source,target,kind,line,provenance,metadata FROM edges WHERE kind<>'contains'"):
            if source not in self.nodes or target not in self.nodes:
                continue
            a, b = self.nodes[source], self.nodes[target]
            if not covers(language, a[2]):
                continue
            if kind in ("extends", "implements"):
                self.inherits.add((bare(a[1]), bare(b[1])))
            if provenance == "heuristic" or meta and '"synthesizedBy"' in meta or "route" in (a[0], b[0]):
                self.synthetic += 1
            elif b[0] in NO_DECLARATION:
                self.own += 1  # an import statement and its own node
            else:
                # Some links to constants have no line, only the declaration that uses it.
                first, last = (line, line) if line else a[3:5]
                if line and kind in ("extends", "implements"):
                    first, last = min(line, a[3]), max(line, a[3])  # the head of the declaration
                self.links.add((a[2], first, last, target))
        self.known = {}
        self.named, self.tags = collections.defaultdict(set), collections.defaultdict(set)
        for id, node in self.nodes.items():
            if language in ("cpp", "objc") and node[0] in CALLS and bare(node[1]) == owner(node):
                self.named[bare(node[1])].add(id)  # A::A() {} outside of its class
            if language in ("c", "cpp", "objc") and node[0] in TYPES and node[2].endswith(extensions):
                row = text(node[2])[node[3] - 1:node[3]]
                tag = row and re.match(r"\s*typedef\s+(?:struct|union|enum)\s+(\w+)", row[0])
                self.tags[tag[1] if tag else bare(node[1])].add(id)
            if language == "swift" and node[0] in TYPES and node[2].endswith(".swift"):
                # Annotations may stand in front of the keyword.
                head = " ".join(text(node[2])[node[3] - 1:node[3] + 4])
                if re.match(r"(?:\s|@[\w.]+(\([^()]*\))?|\w+\s)*?extension\s+[\w.]*\b%s\b" % re.escape(bare(node[1])), head):
                    self.named[bare(node[1])].add(id)  # a part of that type
            if language == "swift" and node[0] in CALLS and node[2].endswith((".c", ".m")):
                self.tags[bare(node[1])].add(id)

    def find(self, file, line, column, name):
        """Nodes of a declaration. Tools start a node at its annotations, comments,
        keyword or value, so the innermost one of that name around the line counts."""
        key = file, line, column, name
        if key not in self.known:
            self.known[key] = self.search(*key)
        return self.known[key]

    def search(self, file, line, column, name):
        if not name:
            return {self.files[file]} if file in self.files else set()
        rows = self.within.get((file, bare(name)), ())
        if self.language == "objc" and re.match(r"\s*@(interface|implementation|protocol)\b", "".join(self.text(file)[line - 1:line])):
            # An interface, its extensions and categories and the implementation are one class.
            return {r[3] for (_, own), found in self.within.items() if own == bare(name) for r in found if r[2] in TYPES}
        if line is None:
            return {r[3] for r in rows}
        around = [r for r in rows if r[0] <= line <= r[1] and self.declares(file, r, line, column, bare(name))]
        if around:
            inner = max(r[0] for r in around)
        else:
            around = [r for r in rows if line < r[0] <= line + 3]
            inner = min((r[0] for r in around), default=0)
        return {r[3] for r in around if r[0] == inner}

    def alias(self, file, line, column, name):
        """`struct a {}` and `typedef struct a b;` are one type under two names."""
        row = "".join(self.text(file)[line - 1:line]) if line else ""
        tag = re.match(r"\s*typedef\s+(?:struct|union|enum)\s+(\w+)", row) or re.search(r"\b(?:struct|union|enum)\s+(%s)\b" % re.escape(bare(name) or "-"), row)
        if tag:
            return self.tags.get(tag[1], set())
        # `typedef struct a {` some lines above `} b;`
        return {r[3] for (f, _), rows in (self.ending(file, line) if re.match(r"\s*\}", row) else ()) for r in rows}

    def ending(self, file, line):
        if not hasattr(self, "ends"):
            self.ends = collections.defaultdict(list)
            for (f, own), rows in self.within.items():
                for r in rows:
                    if r[2] in TYPES and "typedef" in "".join(self.text(f)[r[0] - 1:r[0]] if f.endswith((".c", ".h", ".cc", ".cpp", ".m", ".mm", ".hpp")) else ()):
                        self.ends[f, r[1]].append(((f, own), [r]))
        return self.ends.get((file, line), ())

    def declares(self, file, row, line, column, name):
        """Not if the name is a parameter or variable inside a node of the same name."""
        first, _, kind, _, start = row
        if self.language in ("haskell", "elisp"):
            return True
        if kind not in CALLS | TYPES or first == line and column is None:
            return True
        lines = self.text(file)[first - 1:line]
        if not lines or lines[0].lstrip().startswith("typedef"):
            return True
        head = blank(lines, True)
        if column is not None:
            head[-1] = head[-1][:column]
        elif len(head) > 1:
            head.pop()
        if start is not None and lines[0].isascii():
            head[0] = head[0][start:] if len(head) > 1 or column is None or start <= column else ""
        own = re.escape(name)
        # In C, `enum name name(...)` has the name twice in the head of the function.
        words = "def|fun|fn|func|function|sub" + ("|class|struct|interface|enum|object|trait|type" if kind in TYPES else "")
        return not re.search(r"(?<![\w$])%s\s*(<[^()<>]*>)?\s*\(|\b(%s)\s+%s(?![\w$])(?!\s*(::|\.))" % (own, words, own), "\n".join(head), re.I if self.language == "vbnet" else 0)

    def same(self, ids):
        """A type and its constructors stand for each other, as `new A()` names both.
        So do the declarations of one Objective-C class."""
        found = set(ids)
        for id in ids:
            kind, name, file, first, last, whole = self.nodes[id]
            name = bare(name)
            if kind in TYPES:
                found |= self.named.get(name, set())
            elif id in self.named.get(name, ()):
                found |= {r[3] for (_, own), rows in self.within.items() if own == name for r in rows if r[2] in TYPES}
            if kind in TYPES:
                for own in CONSTRUCTORS | {name}:
                    found |= {r[3] for r in self.within.get((file, own), ()) if first <= r[0] <= last and r[2] in CALLS}
            elif kind in CALLS:
                for (f, own), rows in ([((file, name), self.within.get((file, name), ()))] if name not in CONSTRUCTORS else self.types(file)):
                    around = [r for r in rows if r[2] in TYPES and r[0] <= first and last <= r[1]]
                    if around and (own == name or name in CONSTRUCTORS):
                        found.add(max(around)[3])
        return found

    def types(self, file):
        if not hasattr(self, "by_file"):
            self.by_file = collections.defaultdict(list)
            for (f, own), rows in self.within.items():
                if any(r[2] in TYPES for r in rows):
                    self.by_file[f].append(((f, own), rows))
        # Only the innermost type around a constructor owns it.
        return [((file, ""), [r for _, rows in self.by_file[file] for r in rows])]


def category(kind):
    return "call" if kind in CALLS else "type" if kind in TYPES else "file" if kind in WHOLE else "data"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("language", choices=EXTENSIONS)
    parser.add_argument("repo")
    parser.add_argument("rows")
    parser.add_argument("graphs", nargs="+")
    parser.add_argument("--out")
    parser.add_argument("--judged", help="write every link that is wrong or missed, for sample.py")
    parser.add_argument("--list", default="")
    parser.add_argument("--limit", type=int, default=20)
    parser.add_argument("--grep", default="")
    parser.add_argument("--seed", type=int, default=41)
    args = parser.parse_args()
    sys.stdout.reconfigure(encoding="utf-8")
    global LANGUAGE
    LANGUAGE = args.language
    extensions = tuple(EXTENSIONS[args.language].split())
    texts = {}

    def text(file):
        if file not in texts:
            with open(os.path.join(args.repo, file), encoding="utf-8", errors="replace") as f:
                texts[file] = f.read().split("\n")
        return texts[file]

    with open(args.rows, encoding="utf-8") as f:
        covered = {p for p in json.loads(next(f))["files"] if covers(args.language, p)}
        uses = [row[:3] + row[4:] + row[3:4] for row in map(json.loads, f) if row[0] in covered]
    if args.language == "php":  # `namespace A\B;` uses nothing, although there may be a class A\B
        uses = [[*u[:3], u[3].lower(), *u[4:]] for u in uses if not re.match(r"\s*namespace\b", text(u[0])[u[2] - 1])]
    if args.language == "vbnet":
        uses = [[*u[:3], u[3].lower(), *u[4:]] for u in uses]
    graphs = {k: Graph(v, args.language, text) for k, v in (g.split("=", 1) for g in args.graphs)}
    by_line = collections.defaultdict(list)
    for use in uses:
        for line in range(use[1], use[2] + 1):
            by_line[use[0], line].append(use)
    # What is linked to is decided once for all tools: a declaration has the kind that
    # any of the graphs gives it. One that no graph has is a local or not a declaration.
    kinds = {}
    for use in uses:
        for target in map(tuple, use[4]):
            if target not in kinds:
                name = target[3]
                found = collections.Counter(category(g.nodes[id][0]) for g in graphs.values() for id in g.find(*target))
                kinds[target] = "file" if not name or args.language in ("cpp", "csharp", "php", "vbnet") and re.match(r"\s*(inline\s+)?[Nn]amespace\b", "".join(text(target[0])[(target[1] or 1) - 1:target[1] or 1])) else max(found, key=lambda k: (found[k], k)) if found else None
    def made_up(use):
        """A member that Kotlin or Scala generates, such as copy(). The compiler names its class."""
        return args.language in ("kotlin", "scala") and use[4] and all(bare(t[3]) != use[3] and kinds[tuple(t)] == "type" for t in use[4]) \
            and not IMPORTS.match(text(use[0])[use[1] - 1])

    # The compiler's links, once per line and set of declarations.
    wanted, macros = {}, 0
    unknown = collections.Counter()
    for use in uses:
        if not use[4] or use[5] in ("local", "front", "implements", "quoted") or made_up(use):
            continue
        if any(t[:2] == [use[0], use[2]] and t[3] == use[3] and t[2] in (None, use[6]) for t in use[4]):
            continue  # the declaration itself
        row = text(use[0])[use[2] - 1]
        if use[3] == "var" and args.language == "csharp":
            continue  # an inferred type that is not written
        if args.language in ("c", "cpp") and re.match(r"\w", use[3]) and all(re.match(r"\w", t[3]) and bare(t[3]) != use[3] for t in use[4]):
            macros += 1
            continue  # from the body of a macro
        if args.language == "ruby" and re.match(r"\w", use[3]) and use[3].rstrip("=") not in row and not re.search(r"\bnew\b|\bsuper\b", row):
            continue  # called from inside of Ruby or a library, as method_missing is
        if args.language == "dart" and any(t[0] == use[0] and t[1] < use[2] and re.match(r"\s*(const\s+|factory\s+|external\s+)*%s(\.\w+)?\s*\(" % re.escape(t[3]), row)
                                           and t[3] == use[3] for t in use[4]):
            continue  # the class name in the declaration of its constructor
        kind = {kinds[tuple(t)] for t in use[4]} - {None}
        if kind == {"file"} and use[5] != "include":
            continue  # a module in front of a name
        if not kind:
            unknown[use[3]] += 1
            continue
        key = use[0], use[2], tuple(map(tuple, use[4]))
        old = wanted.get(key)
        wanted[key] = min(use[1], old[0]) if old else use[1], use[3], min(kind)
    summary, listed = {"files": len(covered), "uses": len(uses), "links": dict(collections.Counter(w[2] for w in wanted.values()))}, []
    summary["links_inside_macros_left_out"] = macros
    summary["links_to_nodes_of_no_tool"] = sum(unknown.values())

    def accepts(graph, use):
        """Nodes that a link for this use can lead to."""
        found = set()
        for target in use[4]:
            found |= graph.find(*target)
            if args.language in ("c", "cpp", "objc"):
                found |= graph.alias(*target)
            if args.language == "swift" and target[0].endswith(".h"):
                found |= graph.tags[target[3]]  # the body of a C function
        found = graph.same(found)
        if args.language == "objc" and use[5] not in ("local", "macro", "include"):
            if "|" in use[5]:
                # Clang names the declaration of a method. The body in the class of the receiver
                # or in the nearest class above it is the same method.
                chain, selector = use[5].split("|")
                for own in chain.split():
                    bodies = methods.get((label_of[id(graph)], own, selector.rstrip(":")), set())
                    found |= bodies
                    if bodies:
                        break
        return found

    label_of, methods = {id(g): k for k, g in graphs.items()}, collections.defaultdict(set)
    if args.language == "objc":
        for label, graph in graphs.items():
            for id_, (kind, name, _, _, _, whole) in graph.nodes.items():
                if kind == "method":
                    methods[label, re.split(r"::|\.", whole)[-2:][0], name.rstrip(":")].add(id_)

    # Words whose meaning a tool may know although the compiler reports nothing there.
    IMPLICIT = re.compile(r"\b(super|this|base)\s*\(|(?<![\w)\]])\.init\b|\b(self|super)\.init\b|\bSelf\b|\bnew\s+(static|self|parent)\b|\bsuper\b|\b(MyBase|MyClass|Me)\.New\b")

    def silent(file, first, last, name, here):
        """Whether the name stands somewhere on the lines and the compiler does not say what it is."""
        spots = {(u[2], u[6]) for u in here if u[3] == name}
        if any(c is None for _, c in spots):
            return False
        around = r"(?<![\w$@])(?<!(?<!:):)%s(?![\w$?!]|:(?!:))" if args.language == "elixir" else HASKELL[bool(re.match(r"\w", name))] if args.language == "haskell" else r"(?<![\w$])%s(?![\w$])"
        if args.language == "elisp":
            around = ELISP
        if args.language in SHELLS:
            around = r"(?<![\w$-])%s(?![\w-])"
        for number, row in enumerate(blank(text(file)[first - 1:last]), first):
            for m in re.finditer(around % re.escape(name), row, re.I if args.language in ANY_CASE else 0):
                if (number, m.start()) not in spots:
                    return True
        return False

    judged_links = []
    above = collections.defaultdict(set)  # supertypes by name, from all graphs
    for graph in graphs.values():
        for source, target in graph.inherits:
            above[source].add(target)

    def inherits(a, b):
        seen, todo = set(), [a]
        while todo:
            for up in above.get(todo.pop(), ()):
                if up not in seen:
                    seen.add(up)
                    todo.append(up)
        return b in seen

    for label, graph in graphs.items():
        cache = {}
        def nodes(use):
            key = id(use)
            if key not in cache:
                cache[key] = accepts(graph, use)
            return cache[key]
        counts, near, states = collections.Counter(), collections.Counter(), {}
        have = collections.defaultdict(set)
        spans = collections.defaultdict(list)
        for file, first, last, target in graph.links:
            if file not in covered:
                counts["unjudged_file"] += 1
                continue
            for line in range(first, last + 1):
                have[file, line].add(target)
            node = graph.nodes[target]
            name, here = bare(node[1]), []
            for line in range(first, last + 1):
                here += by_line.get((file, line), ())
            exact = [u for u in here if first <= u[2] <= last]
            if any(target in nodes(u) for u in here):
                state = "confirmed"
                counts["exact_line"] += any(target in nodes(u) for u in exact)
            elif node[0] in WHOLE and args.language not in ("elixir", "haskell") and not any(u[5] == "include" for u in here):
                state = "unjudged_module"
            elif any(u[5] == "macro" and u[3] == name for u in here):
                row = text(node[2])[node[3] - 1:node[3]]
                state = "confirmed" if row and re.match(r"\s*#\s*define\b", row[0]) else "wrong"
            elif any(u[5] == "open" and u[3] == name for u in here) and node[2] not in covered:
                state = "unjudged_name"
            elif not here:
                state = "unjudged_line"
            elif any(u[5] == "silent" and u[3] == name for u in here):
                state = "unjudged_name"  # notation of Lean that the compiler does not report
            elif args.language == "lua" and any(u[5] == "silent" for u in here) and not any(u[3] == name for u in here):
                state = "unjudged_name"  # a variable for a value that the server does not know
            elif silent(file, first, last, name, here):
                state = "unjudged_name"
            elif args.language == "swift" and node[0] in TYPES and any(re.search(r"[\w)\]?!]\[", row) for row in text(file)[first - 1:last]) \
                    and not any(re.search(r"\b%s\b" % re.escape(name), row) for row in text(file)[first - 1:last]):
                state = "unjudged_name"  # `value[key]`: the compiler rows leave out subscripts
            elif args.language == "python" and any("fixture" in row and "@" in row for row in text(node[2])[max(0, node[3] - 5):node[3] + 1]) and any(u[3] == name and any(t[0] == file for t in u[4]) for u in here):
                state = "unjudged_name"  # pytest passes a fixture to the parameter of that name
            elif any(made_up(u) for u in here if u[3] == name):
                state = "unjudged_name"
            elif any(u[3] == name for u in here):
                state = "wrong"
                # Another declaration of that name in the same file, mostly an overload.
                counts["wrong_same_name_and_file"] += any(t[0] == node[2] and bare(t[3]) == name for u in here if u[3] == name for t in u[4])
            elif any(IMPLICIT.search(row) for row in text(file)[first - 1:last]):
                state = "unjudged_name"
            elif silent(file, last + 1, last + 10, name, [u for l in range(last + 1, last + 11) for u in by_line.get((file, l), ())]):
                state = "unjudged_name"  # further down in a call over several lines
            else:
                state = "wrong"
                counts["wrong_name_not_on_line"] += 1
            counts[state] += 1
            if state == "wrong":
                # Sensitivity: the same method in a super- or subtype, or another overload of it.
                owners = {owner(graph.nodes[id]) for u in here if u[3] == name for id in nodes(u) if graph.nodes[id][0] == node[0]}
                mine = owner(node)
                counts["wrong_overload"] += mine in owners
                counts["wrong_override"] += mine not in owners and node[0] in CALLS and any(o and mine and (inherits(o, mine) or inherits(mine, o)) for o in owners)
                for distance in (3, 10):
                    counts["wrong_but_within_%d_lines" % distance] += any(target in nodes(u) for l in range(first - distance, last + distance + 1) for u in by_line.get((file, l), ()))
            if args.judged and state == "wrong" or args.list.startswith(label + "/"):
                listed.append((state, file, first, "%s %s %s:%s" % node[:4], sorted({"%s->%s" % (u[3], u[4][:1] or u[5] or "outside") for u in here if state != "wrong" or u[3] == name} or {"%s" % u[3] for u in here})[:4]))
        found, outside = collections.defaultdict(collections.Counter), collections.Counter()
        for (file, last, targets), (first, name, kind) in wanted.items():
            uses_here = [u for u in by_line[file, last] if u[2] == last and tuple(map(tuple, u[4])) == targets]
            nodes_of = set().union(*(nodes(u) for u in uses_here))
            exact = bool(nodes_of & have.get((file, last), set()))
            ok = exact or any(nodes_of & have.get((file, line), set()) for line in range(first, last))
            found[kind]["links"] += 1
            found[kind]["found"] += ok
            found[kind]["exact_line"] += exact
            if kind != "data" and not IMPORTS.match(text(file)[first - 1]):
                outside["links"] += 1
                outside["found"] += ok
            if not ok:
                found[kind]["no_node"] += not nodes_of
                found[kind]["file_not_indexed"] += file not in graph.files
                if args.judged and kind != "data" or args.list.startswith(label + "/"):
                    listed.append(("missed", file, last, name, ["%s %s:%s" % (kind, t[0], t[1]) for t in targets][:2] + ([] if nodes_of else ["no node"])))
        if args.judged and not args.list:
            judged_links += [[label, *row] for row in listed]
            listed = []
        main_kinds = [found[k] for k in ("call", "type", "file") if k in found]
        share = lambda a, b: round(100 * a / b, 2) if b else None
        total = sum(main_kinds, collections.Counter())
        every = sum(found.values(), collections.Counter())
        judged = counts["confirmed"] + counts["wrong"]
        summary[label] = {
            "correct": share(counts["confirmed"], judged), "found": share(total["found"], total["links"]),
            "confirmed": counts["confirmed"], "wrong": counts["wrong"], "links": total["links"], "links_found": total["found"],
            "correct_exact_line": share(counts["exact_line"], judged), "found_exact_line": share(total["exact_line"], total["links"]),
            "correct_with_overloads_and_overrides": share(counts["confirmed"] + counts["wrong_overload"] + counts["wrong_override"], judged),
            "found_outside_imports": share(outside["found"], outside["links"]), "links_outside_imports": outside["links"], "links_found_outside_imports": outside["found"],
            "found_with_data": share(every["found"], every["links"]),
            "unjudged": sum(v for k, v in counts.items() if k.startswith("unjudged")),
            **{k: counts[k] for k in ("unjudged_file", "unjudged_line", "unjudged_name", "unjudged_module", "wrong_overload", "wrong_override", "wrong_same_name_and_file", "wrong_name_not_on_line", "wrong_but_within_3_lines", "wrong_but_within_10_lines")},
            "missed_no_node": total["no_node"], "missed_file_not_indexed": total["file_not_indexed"],
            "files_not_indexed": sum(f not in graph.files for f in covered),
            "synthesised_left_out": graph.synthetic, "own_import_nodes_left_out": graph.own,
            "kinds": {k: dict(v) for k, v in sorted(found.items())}}
    if args.judged:
        with open(args.judged, "w", encoding="utf-8", newline="\n") as f:
            f.writelines(json.dumps(row) + "\n" for row in judged_links)
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as f:
            f.write(json.dumps(summary, indent=1) + "\n")
    if args.list:
        state = args.list.split("/")[1]
        some = sorted({(r[1], r[2], r[3], str(r[4])) for r in listed if r[0].startswith(state)})
        some = [r for r in some if re.search(args.grep, " ".join(map(str, r)))]
        random.seed(args.seed)
        print(args.list, len(some))
        for file, line, what, why in random.sample(some, min(args.limit, len(some))):
            print("%s:%s  %s  | %s\n      %s" % (file, line, what, why, text(file)[line - 1].strip()[:170]))
        return
    for label in graphs:
        s = summary[label]
        print("%-10s" % label, " ".join("%s=%s" % (k, s[k]) for k in ("correct", "found", "confirmed", "wrong", "links", "unjudged", "correct_exact_line", "found_exact_line", "found_with_data", "found_outside_imports", "correct_with_overloads_and_overrides", "wrong_name_not_on_line")))


if __name__ == "__main__":
    main()
