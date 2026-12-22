# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Print what the Scala compiler binds, from the SemanticDB files of semanticdb-scalac.

python baseline/jvm-audit/scala.py REPO TARGETROOT > scala.tsv

Compile with `-Yrangepos -Xplugin:semanticdb-scalac_VERSION.jar`, `-P:semanticdb:sourceroot:REPO`,
`-P:semanticdb:targetroot:TARGETROOT` and `-P:semanticdb:synthetics:on`.

Columns: file, kind (call, new, ref, import, type, annotation), line, column and name of
the use, then file, UTF-16 offset and name of the declaration (empty if it is outside),
then 1. The compiler knows only names, so a call gets one row for the place where its
expression starts. A generated `apply` or constructor stands for its class.
"""
import collections, os, re, sys

TOKEN = re.compile(r'''\s+|//[^\n]*|/\*.*?\*/|(?:[a-z]\w*)?""".*?"""+|(?:[a-z]\w*)?"(?:\\.|[^"\\\n])*"|'(?:\\u\w{4}|\\.|[^'\\\n])'|`[^`\n]+`|[A-Za-z_$][\w$]*|\d[\w.]*|[-+*/<>=!:&|^%~#@?\\]+|.''', re.S)
WORD = re.compile(r"`|[^\W\d]|[-+*/<>=!:&|^%~#?\\$]")
KEYWORDS = set("new this super if else match case val var def class object trait extends with import package for while do yield return throw try catch finally type lazy implicit override private protected final sealed abstract = => <- : @ # <: >: _".split())
CLOSE = {"(": ")", "[": "]", "{": "}"}


def fields(data):
    """Fields of one protobuf message."""
    at, found = 0, collections.defaultdict(list)

    def number():
        nonlocal at
        value = shift = 0
        while True:
            byte = data[at]
            at += 1
            value |= (byte & 127) << shift
            shift += 7
            if byte < 128:
                return value

    while at < len(data):
        key = number()
        if key & 7 == 0:
            found[key >> 3].append(number())
        else:
            size = number() if key & 7 == 2 else {1: 8, 5: 4}[key & 7]
            found[key >> 3].append(data[at:at + size])
            at += size
    return found


def span(data):
    found = fields(data)
    return tuple((found.get(i) or [0])[0] for i in (1, 2, 3, 4))


def applied(data):
    """Symbol that a generated tree calls, below its type arguments: `X.apply`."""
    found = fields(data)
    for tag in (1, 8):  # ApplyTree, TypeApplyTree
        for tree in found[tag]:
            return applied(fields(tree)[1][0])
    for tree in found[7]:  # SelectTree
        select = fields(tree)
        if select[1] and fields(select[1][0])[6]:  # of the original
            return fields(select[2][0])[1][0].decode()
    return None


def owner(symbol):
    """Class of a generated member, or None."""
    match = re.match(r"(.*[#./])(?:apply|unapply|copy|`<init>`)\((?:\+\d+)?\)\.$", symbol)
    return match and re.sub(r"\.$", "#", match[1])


def main():
    repo, target = sys.argv[1:3]
    documents, declared, nested, functions, variables = [], {}, collections.defaultdict(list), set(), set()
    for folder, _, files in os.walk(target):
        for file in sorted(files):
            if not file.endswith(".semanticdb"):
                continue
            with open(os.path.join(folder, file), "rb") as f:
                data = f.read()
            for document in map(fields, fields(data)[1]):
                path = document[2][0].decode()
                with open(os.path.join(repo, path), encoding="utf-8", newline="") as f:
                    text = f.read()
                starts = [0] + [m.end() for m in re.finditer("\n", text)]
                documents.append((path, text, starts, document))
                for occurrence in map(fields, document[6]):
                    symbol = occurrence[2][0].decode()
                    if (occurrence.get(3) or [0])[0] == 2 and occurrence[1]:
                        line, column, _, end = span(occurrence[1][0])
                        at = starts[line] + column
                        shift = 0 if text.isascii() else sum(c > "\uffff" for c in text[:at])
                        name = text[at:starts[line] + end]
                        # The place of a constructor is not a name.
                        if WORD.match(name) and name != "this":
                            place = (path, at + shift, name.strip("`"))
                            # The symbols of local declarations count from 0 in each file.
                            if symbol.startswith("local"):
                                symbol = path + symbol
                                nested[path, place[2]].append(place)
                                if text[:at].rstrip().endswith("def"):
                                    functions.add(symbol)
                            if text[:at].rstrip().endswith("var"):
                                variables.add(symbol)
                            declared.setdefault(symbol, place)

    def declaration(path, at, name, symbol):
        if symbol.startswith("local"):
            # The generated object of a local case class has no place of its own.
            places = [p for p in nested[path, name] if p[1] <= at]
            return declared.get(path + symbol) or max(places, default=None)
        if "`<init>`" not in symbol and symbol in declared:
            return declared[symbol]
        if own := owner(symbol):
            return declared.get(own)
        # A setter is generated for a variable.
        symbol = re.sub(r"_=`?\(\)\.$", "().", symbol).replace("`", "")
        # The object of a case class is generated too.
        return declared.get(symbol) or symbol.endswith(".") and declared.get(symbol[:-1] + "#") or None

    rows = set()
    for path, text, starts, document in documents:
        lines = {}

        def place(at):
            import bisect
            line = bisect.bisect_right(starts, at) - 1
            return line + 1, at - starts[line]

        uses, inner = collections.defaultdict(set), collections.defaultdict(set)
        for occurrence in map(fields, document[6]):
            if not occurrence[1]:
                continue
            line, column, *_ = span(occurrence[1][0])
            if (occurrence.get(3) or [0])[0] != 2:
                uses[starts[line] + column].add(occurrence[2][0].decode())
        for synthetic in map(fields, document[12]):
            line, column, last, end = span(synthetic[1][0])
            symbol = applied(synthetic[2][0])
            if symbol and re.search(r"[#.]apply\((\+\d+)?\)\.$", symbol):
                inner[starts[last] + end].add(symbol)
        tokens = []
        for match in TOKEN.finditer(text):
            if not re.match(r"\s|//|/\*", match.group()):
                tokens.append((match.start(), match.group()))
        partner, stack = {}, []
        for i, (_, token) in enumerate(tokens):
            if token in CLOSE:
                stack.append(i)
            elif stack and token == CLOSE[tokens[stack[-1]][1]]:
                partner[stack.pop()] = i

        def emit(kind, at, name, symbols):
            name = name.strip("`")
            if re.search(r"\s", name):  # a literal
                return
            for symbol in symbols:
                found = declaration(path, at, name, symbol)
                line, column = place(at)
                rows.add((path, kind, line, column, name) + (found or ("", "", "")) + (1,))

        def follow(i, brackets):
            """End of a chain and its names: `a.b(x).c`."""
            names = []
            while i < len(tokens):
                at, token = tokens[i]
                if token in CLOSE and i in partner:
                    i = partner[i] + 1
                elif WORD.match(token) and token not in KEYWORDS or token in ("this", "super"):
                    names.append(i)
                    i += 1
                else:
                    i += 1
                while i < len(tokens) and tokens[i][1] in CLOSE and i in partner and (
                        brackets and tokens[i][1] != "{" or brackets and "\n" not in text[tokens[i - 1][0]:tokens[i][0]] or tokens[i][1] == "["):
                    i = partner[i] + 1
                if i + 1 < len(tokens) and tokens[i][1] == "." and not re.match(r"[)\]},;]", tokens[i + 1][1]):
                    i += 1
                    continue
                return i, names
            return i, names

        for i, (at, token) in enumerate(tokens):
            before = tokens[i - 1][1] if i else ""
            if token == "import":
                line_end = i + 1
                symbols, first = [], tokens[i + 1][1]
                depth = 0
                while line_end < len(tokens):
                    start, word = tokens[line_end]
                    if depth == 0 and line_end > i + 1 and "\n" in text[tokens[line_end - 1][0]:start] and tokens[line_end - 1][1] not in (".", ","):
                        break
                    depth += (word == "{") - (word == "}")
                    follows = tokens[line_end + 1][1] if line_end + 1 < len(tokens) else ""
                    if follows != "." and tokens[line_end - 1][1] != "=>":
                        symbols += uses.get(start, ())
                        # `import a.B._` names the object.
                        if word == "_" and line_end > i + 2:
                            symbols += uses.get(tokens[line_end - 2][0], ())
                    line_end += 1
                if WORD.match(first):
                    emit("import", at, first, symbols or ["outside/"])
                continue
            if token == "new" and i + 1 < len(tokens):
                _, names = follow(i + 1, False)
                if names:
                    last = names[-1]
                    emit("new", at, tokens[last][1], uses.get(tokens[last][0], ()))
                continue
            if token == "@" and i + 1 < len(tokens):
                _, names = follow(i + 1, False)
                for last in names[-1:]:
                    for start in (at, tokens[i + 1][0]):
                        emit("annotation", start, tokens[last][1], uses.get(tokens[last][0], ()))
                continue
            if before == "." or token in KEYWORDS and token not in ("this", "super") or token in ")]},;.":
                if token not in ("this", "super") and before != ".":
                    continue
            if WORD.match(token):
                emit("type", at, token, uses.get(at, ()))
            _, names = follow(i, True)
            for name in names:
                start, word = tokens[name]
                symbols = uses.get(start, set())
                after = tokens[name + 1][1] if name + 1 < len(tokens) else ""
                emit("ref", at, word, symbols)
                if after in CLOSE:
                    # `x(..)` calls the `apply` of a value. It can come after type arguments or
                    # a parameter list.
                    end, calls = name, set()
                    while True:
                        calls |= inner.get(tokens[end][0] + len(tokens[end][1]), set())
                        if end + 1 in partner and tokens[end + 1][1] in CLOSE:
                            end = partner[end + 1]
                        else:
                            break
                    # Reading a variable is no call, its `apply` is.
                    symbols = symbols - variables
                    # A local name without a place is the object of a case class.
                    direct = {s for s in symbols if s.endswith(").") or s.startswith("local") and (
                        path + s in functions or path + s not in declared)}
                    emit("call", at, word, direct | calls or uses.get(start) and ["outside/"] or ())
            if names and before == ":":
                continue
            # A type starts at its first name: `a.B`.
            _, path_names = follow(i, False)
            if len(path_names) > 1:
                last = path_names[-1]
                emit("type", at, tokens[last][1], uses.get(tokens[last][0], ()))
    out = sys.stdout
    out.reconfigure(encoding="utf-8", newline="\n")
    for row in sorted(rows, key=lambda r: tuple(map(str, r))):
        print(*row, sep="\t")


if __name__ == "__main__":
    main()
