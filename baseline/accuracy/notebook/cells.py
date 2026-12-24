# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Write the Python of notebooks to files that the judge of Python can read.

python baseline/accuracy/notebook/cells.py view REPO VIEW
python baseline/accuracy/notebook/cells.py rows ROWS.jsonl OUT.jsonl

VIEW gets the Python files of REPO, and for each `a.ipynb` two copies of its code cells:
`a__ipynb.py` for pyright and `a.ipynb` for score.py. Each line of a cell stands on its line
of the notebook. IPython turns magics into Python. A cell that is still no Python cannot run
and is left out. `rows` gives the rows of the first copy the name of the notebook.
This does not share code with freeCG. json.loads reads the notebook, and the lines are found
by searching the text for each string.
"""
import ast, json, os, subprocess, sys, warnings

LIMIT = 2 * 1024 * 1024  # freeCG does not read larger files


def cells(book):
    kernel = book.get("metadata", {})
    name = kernel.get("kernelspec", {}).get("language") or kernel.get("language_info", {}).get("name") or "python"
    if "python" not in name.lower():
        return
    for cell in book.get("cells") or [c for sheet in book.get("worksheets", []) for c in sheet["cells"]]:
        yield cell


def strings(value):
    return [value] if isinstance(value, str) else value


def place(raw, start, text):
    """The line of the next string with this text."""
    for ascii in (False, True):
        coded = json.dumps(text, ensure_ascii=ascii)
        at = start
        while at < len(raw):
            if raw[at].strip().rstrip(",").endswith(coded):
                return at
            at += 1
    raise LookupError(text)


def convert(data, count):
    from IPython.core.inputtransformer2 import TransformerManager
    raw = data.split("\n")
    out, at = [""] * len(raw), 0
    for cell in cells(json.loads(data)):
        source = strings(cell.get("source", cell.get("input", [])))
        lines = []
        for text in source:
            if not text:
                continue
            at = place(raw, at, text) + 1
            lines.append(at - 1)
        if cell["cell_type"] != "code" or not source:
            continue
        code = "".join(source)
        if any("\n" in text.rstrip("\n") for text in source):
            count["cells on one line"] += 1
            continue
        first = code.lstrip().split("\n")[0]
        if first.startswith("%%"):
            if first.split()[0] not in ("%%time", "%%timeit", "%%capture", "%%prun"):
                count["cells of another language"] += 1
                continue
            code = code.replace(first, "", 1)
        try:
            made = TransformerManager().transform_cell(code)
        except SyntaxError:
            made = code
        want = code.rstrip("\n").count("\n")
        if made.rstrip("\n").count("\n") != want:
            made = code
        try:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                ast.parse(made)
        except (SyntaxError, ValueError):
            count["cells that are no Python"] += 1
            continue
        count["cells"] += 1
        for line, text in zip(lines, made.split("\n")):
            out[line] = text
    return "\n".join(out)


def view(repo, target):
    import collections
    count, seen = collections.Counter(), set()
    names = subprocess.check_output(["git", "-C", repo, "ls-files", "-z", "*.py", "*.pyw", "*.ipynb"], text=True, encoding="utf-8").split("\0")
    for name in filter(None, names):
        full = os.path.join(target, name)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        # The commit, since a disk that ignores letter case has only one of `a.ipynb` and `A.ipynb`.
        raw = subprocess.check_output(["git", "-C", repo, "show", "HEAD:" + name])
        if name.lower() in seen:
            count["names that differ only in letter case"] += 1
            continue
        seen.add(name.lower())
        if not name.endswith(".ipynb"):
            with open(full, "wb") as f:
                f.write(raw)
            continue
        count["notebooks"] += 1
        data = raw.decode("utf-8", "replace")
        if len(raw) > LIMIT:
            count["over 2 MB"] += 1
            continue
        try:
            text = convert(data, count)
        except (LookupError, ValueError, KeyError, AttributeError) as error:
            count["not read"] += 1
            print(name, repr(error)[:200], file=sys.stderr)
            continue
        for path in (full, full[:-len(".ipynb")] + "__ipynb.py"):
            with open(path, "w", encoding="utf-8", newline="") as f:
                f.write(text)
    subprocess.check_call(["git", "init", "-q", target])
    subprocess.check_call(["git", "-C", target, "-c", "core.autocrlf=false", "add", "-A"])
    print(dict(count))


def rows(source, target):
    def name(value):
        if isinstance(value, str) and value.endswith("__ipynb.py"):
            return value[:-len("__ipynb.py")] + ".ipynb"
        return [name(v) for v in value] if isinstance(value, list) else value
    with open(source, encoding="utf-8") as f, open(target, "w", encoding="utf-8", newline="\n") as out:
        for row in map(json.loads, f):
            row = {k: name(v) for k, v in row.items()} if isinstance(row, dict) else name(row)
            out.write(json.dumps(row, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    {"view": view, "rows": rows}[sys.argv[1]](*sys.argv[2:])
