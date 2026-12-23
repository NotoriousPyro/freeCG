# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

"""Judge the SQL links of freeCG with a database that has run the same files.

python baseline/accuracy/sql.py CONFIG.json NAME... [--list wrong|missed|unjudged] [--out FILE]

CONFIG.json names the projects:
  {"name": {"repo": DIR, "graph": baseline.sqlite, "engine": "postgres" | "sqlite",
            "files": [GLOB, ...], "skip": REGEX, "replace": [[REGEX, TEXT], ...],
            "before": SQL, "dsn": DSN}}

The files run in the order of the globs, in each by the numbers of their names. After each file
the catalog says which object uses which other one. PostgreSQL says it for tables, views,
indexes, triggers, policies and types. plpgsql_check says it for bodies in PL/pgSQL. Bodies in
SQL are made again with BEGIN ATOMIC, which PostgreSQL resolves. SQLite says it through
foreign_key_list and its authorizer.

A link is a pair of objects. It is correct if the database had it after any file, and if its
target is a declaration that was in force then. It is judged only if the database knows both
ends and could read the body. README.md, section SQL, has the rule in full.
"""
import argparse, collections, glob, json, os, re, sqlite3, sys

EXTENSION = "o.oid NOT IN (SELECT objid FROM pg_depend WHERE deptype='e' AND classid='{}'::regclass)"
OWN = "n.nspname NOT IN ('pg_catalog','information_schema','pg_toast')"

# Every object with a stable name: class, oid, kind, schema and name.
OBJECTS = f"""
SELECT 'pg_class'::regclass::oid, o.oid, CASE o.relkind WHEN 'S' THEN 'sequence' WHEN 'i' THEN 'index' WHEN 'I' THEN 'index' WHEN 'c' THEN 'type' ELSE 'table' END,
       n.nspname, o.relname::text FROM pg_class o JOIN pg_namespace n ON n.oid=o.relnamespace WHERE {OWN} AND {EXTENSION.format('pg_class')}
UNION ALL
SELECT 'pg_proc'::regclass::oid, o.oid, 'function', n.nspname, o.proname FROM pg_proc o JOIN pg_namespace n ON n.oid=o.pronamespace WHERE {OWN} AND {EXTENSION.format('pg_proc')}
UNION ALL
SELECT 'pg_type'::regclass::oid, o.oid, CASE WHEN c.relkind IS NULL OR c.relkind='c' THEN 'type' ELSE 'table' END, n.nspname, coalesce(c.relname,e.typname,o.typname) FROM pg_type o
  LEFT JOIN pg_type e ON e.oid=o.typelem AND o.typcategory='A' LEFT JOIN pg_class c ON c.oid=coalesce(e.typrelid,o.typrelid) AND c.oid<>0
  JOIN pg_namespace n ON n.oid=coalesce(c.relnamespace,e.typnamespace,o.typnamespace) WHERE {OWN} AND {EXTENSION.format('pg_type')}
UNION ALL
SELECT 'pg_trigger'::regclass::oid, o.oid, 'trigger', n.nspname, c.relname::text||'.'||o.tgname FROM pg_trigger o JOIN pg_class c ON c.oid=o.tgrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE NOT o.tgisinternal AND o.tgparentid=0
UNION ALL
SELECT 'pg_policy'::regclass::oid, o.oid, 'policy', n.nspname, c.relname::text||'.'||o.polname FROM pg_policy o JOIN pg_class c ON c.oid=o.polrelid JOIN pg_namespace n ON n.oid=c.relnamespace
"""

# Uses that the catalog records. Constraints, defaults and rules count for their table or view.
USES = """
WITH d AS (
  SELECT CASE WHEN d.classid='pg_constraint'::regclass THEN 'pg_class'::regclass::oid WHEN d.classid IN ('pg_attrdef'::regclass,'pg_rewrite'::regclass) THEN 'pg_class'::regclass::oid ELSE d.classid END AS class,
         CASE WHEN d.classid='pg_constraint'::regclass THEN (SELECT conrelid FROM pg_constraint WHERE oid=d.objid AND conparentid=0)
              WHEN d.classid='pg_attrdef'::regclass THEN (SELECT adrelid FROM pg_attrdef JOIN pg_attribute ON attrelid=adrelid AND attnum=adnum AND attislocal WHERE pg_attrdef.oid=d.objid)
              WHEN d.classid='pg_rewrite'::regclass THEN (SELECT ev_class FROM pg_rewrite WHERE oid=d.objid) ELSE d.objid END AS oid,
         d.refclassid AS target, d.refobjid AS other, d.classid AS via
  FROM pg_depend d WHERE d.deptype IN ('n','a') AND d.refclassid IN ('pg_class'::regclass,'pg_proc'::regclass,'pg_type'::regclass)
)
SELECT DISTINCT class, oid, target, other FROM d
WHERE NOT (class=target AND oid=other AND via<>'pg_constraint'::regclass)
  AND NOT EXISTS (SELECT 1 FROM pg_class s WHERE s.oid=d.oid AND class='pg_class'::regclass AND (s.relkind='S' OR s.relispartition AND s.relkind IN ('i','I')))
  AND NOT (via='pg_class'::regclass AND target='pg_type'::regclass AND EXISTS (SELECT 1 FROM pg_class s WHERE s.oid=d.oid AND s.relkind IN ('v','m')))
UNION SELECT 'pg_class'::regclass, conrelid, 'pg_class'::regclass, confrelid FROM pg_constraint WHERE contype='f' AND conparentid=0
"""
# A key on its own table, which pg_depend shows for every CHECK.
KEYS = "SELECT conrelid FROM pg_constraint WHERE contype='f' AND conrelid=confrelid"
BACKED = "SELECT conindid FROM pg_constraint WHERE contype IN ('p','u','x')"


def natural(path):
    return [int(p) if p.isdigit() else p for p in re.split(r"(\d+)", path)]


class Judge:
    """Pairs of objects that a database had, and the files whose declaration was in force."""

    def __init__(self):
        self.pairs = collections.defaultdict(set)
        self.known = set()
        self.unread = set()
        self.made = {}
        self.later = {}
        self.errors = []

    def close(self):
        pass

    def pair(self, source, target):
        self.pairs[source, target].add(self.made.get(target))


class Postgres(Judge):
    def __init__(self, dsn, before):
        super().__init__()
        import psycopg
        self.psycopg = psycopg
        self.server, self.name = dsn, f"judged_{os.getpid()}"
        with psycopg.connect(dsn, autocommit=True) as db:
            db.execute(f"CREATE DATABASE {self.name}")
        self.dsn = f"{dsn} dbname={self.name}"
        self.db = psycopg.connect(self.dsn, autocommit=True)
        self.db.execute("CREATE SCHEMA judge")
        self.db.execute("CREATE EXTENSION plpgsql_check SCHEMA judge")
        self.db.execute("CREATE TABLE judge.log(class oid, id oid)")
        self.db.execute("CREATE FUNCTION judge.note() RETURNS event_trigger LANGUAGE plpgsql SECURITY DEFINER AS $$ BEGIN INSERT INTO judge.log"
                        " SELECT classid, objid FROM pg_event_trigger_ddl_commands() WHERE command_tag LIKE 'CREATE%'; END $$")
        self.db.execute("CREATE EVENT TRIGGER judge_note ON ddl_command_end EXECUTE FUNCTION judge.note()")
        if before:
            self.db.execute(before)
        self.read = {}
        self.first = {}

    def close(self):
        self.db.close()
        with self.psycopg.connect(self.server, autocommit=True) as db:
            db.execute(f"DROP DATABASE {self.name} WITH (FORCE)")

    def run(self, path, text):
        import subprocess
        # psql knows \i, COPY and variables.
        done = subprocess.run(PSQL + ["-d", self.name], input=text.encode(), capture_output=True)
        for line in done.stderr.decode(errors="replace").splitlines():
            if "ERROR" in line or "FATAL" in line:
                self.errors.append(f"{path}: {line}")
        self.snapshot(path)

    def snapshot(self, path):
        db = self.db
        names = {}
        for cls, oid, kind, schema, name in db.execute(OBJECTS):
            if schema != "judge":
                # A later file can rename an object. Its declaration keeps the first name.
                now = (kind, schema.lower(), name.lower())
                names[cls, oid] = self.first.setdefault((cls, oid), now)
                self.later[now] = names[cls, oid]
        for cls, oid in db.execute("SELECT class, id FROM judge.log"):
            if (cls, oid) in names:
                self.made[names[cls, oid]] = path
        db.execute("TRUNCATE judge.log")
        self.known.update(names.values())
        classes = dict(db.execute("SELECT relname, oid FROM pg_class WHERE relname IN ('pg_class','pg_proc','pg_type','pg_trigger') AND relnamespace='pg_catalog'::regnamespace").fetchall())
        selves = {row[0] for row in db.execute(KEYS)}
        backed = {row[0] for row in db.execute(BACKED)}

        def note(source, target):
            a, b = names.get(source), names.get(target)
            if not a or not b or a == b and source[1] not in selves:
                return
            if a[0] == "index" and source[1] in backed:
                return
            self.pair(a, b)

        for cls, oid, target, other in db.execute(USES).fetchall():
            note((cls, oid), (target, other))
        for child, parent in db.execute("SELECT inhrelid, inhparent FROM pg_inherits").fetchall():
            if names.get((classes["pg_class"], child), ("",))[0] == "table":
                note((classes["pg_class"], child), (classes["pg_class"], parent))
        self.bodies(names, classes, note)

    def uses(self, oid, table, views):
        """plpgsql_check names the tables below a view, not the view. So the views become tables while it looks."""
        ask = "SELECT type, oid FROM judge.plpgsql_show_dependency_tb(%s::oid::regprocedure, %s::oid::regclass)"
        if not views or any(view == table for view, *_ in views):
            return self.db.execute(ask, (oid, table)).fetchall()
        with self.db.transaction(force_rollback=True):
            stands = {}
            for view, schema, name in views:
                self.db.execute(f"ALTER VIEW {schema}.{name} RENAME TO judge_view_{view}")
                self.db.execute(f"CREATE TABLE {schema}.{name} (LIKE {schema}.judge_view_{view})")
                stands[self.db.execute("SELECT %s::regclass::oid", (f"{schema}.{name}",)).fetchone()[0]] = view
            return [(kind, stands.get(other, other)) for kind, other in self.db.execute(ask, (oid, table)).fetchall()]

    def bodies(self, names, classes, note):
        rows = self.db.execute("SELECT p.oid, l.lanname, md5(pg_get_functiondef(p.oid)), p.prorettype='trigger'::regtype, p.prorettype='event_trigger'::regtype, pg_get_functiondef(p.oid)"
                               " FROM pg_proc p JOIN pg_language l ON l.oid=p.prolang WHERE p.prokind IN ('f','p') AND p.pronamespace NOT IN ('pg_catalog'::regnamespace,'information_schema'::regnamespace,'judge'::regnamespace)").fetchall()
        proc = classes["pg_proc"]
        views = self.db.execute("SELECT c.oid, quote_ident(n.nspname), quote_ident(c.relname) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace"
                                " WHERE c.relkind='v' AND n.nspname NOT IN ('pg_catalog','information_schema','judge')").fetchall()
        # The result depends on the tables too, but only what is new since the last file matters.
        state = hash(frozenset(names.values()))
        for oid, language, text, trigger, event, source in rows:
            own = names.get((proc, oid))
            if not own or self.read.get(own + (oid,)) == (text, state):
                continue
            self.read[own + (oid,)] = (text, state)
            try:
                if language == "plpgsql" and not event:
                    tables = [0]
                    if trigger:
                        tables = [r[0] for r in self.db.execute("SELECT DISTINCT tgrelid FROM pg_trigger WHERE tgfoid=%s", (oid,))]
                        if not tables:
                            self.unread.add(own)
                    for table in tables:
                        for kind, other in self.uses(oid, table, views):
                            cls = {"RELATION": "pg_class", "FUNCTION": "pg_proc", "PROCEDURE": "pg_proc"}.get(kind)
                            if cls:
                                note((proc, oid), (classes[cls], other))
                        # The check stops at the first error, so what is behind it is unknown.
                        errors = self.db.execute("SELECT count(*) FROM judge.plpgsql_check_function_tb(%s::oid::regprocedure, %s::oid::regclass) WHERE level='error'", (oid, table)).fetchone()[0]
                        (self.unread.add if errors else self.unread.discard)(own)
                elif language == "sql":
                    match = re.search(r"\nAS (\$\w*\$)(.*)\1\s*$", source, re.S)
                    if match:
                        body = match[2].strip().rstrip(";")
                        with self.db.transaction(force_rollback=True):
                            path = re.search(r"\n SET search_path TO (.*)", source)
                            if path:
                                self.db.execute("SET LOCAL search_path TO " + path[1])
                            self.db.execute(source[:match.start()] + "\nBEGIN ATOMIC\n" + body + ";\nEND")
                            for target, other in self.db.execute("SELECT refclassid, refobjid FROM pg_depend WHERE classid='pg_proc'::regclass AND objid=%s AND deptype='n'", (oid,)).fetchall():
                                note((proc, oid), (target, other))
                        self.unread.discard(own)
                else:
                    self.unread.add(own)
            except self.psycopg.Error as error:
                self.unread.add(own)
                self.errors.append(f"body {'.'.join(own)}: {str(error).splitlines()[0]}")


class Sqlite(Judge):
    def __init__(self, dsn, before):
        super().__init__()
        self.db = sqlite3.connect(":memory:", isolation_level=None)

    def run(self, path, text):
        try:
            self.db.executescript(text)
        except sqlite3.Error as error:
            self.errors.append(f"{path}: {error}")
        rows = self.db.execute("SELECT type, name, tbl_name, sql, rowid, rootpage FROM sqlite_master").fetchall()
        kinds = {"view": "table"}
        names = {}
        for kind, name, table, sql, *place in rows:
            own = f"{table}.{name}".lower() if kind == "trigger" else name.lower()
            key = (kinds.get(kind, kind), "", own)
            names[kind, name.lower()] = key
            # ALTER TABLE changes the text, but not the place.
            if self.made.get((key, "place")) != place:
                self.made[key, "place"] = place
                self.made[key] = path
            self.known.add(key)
        # A table that got a new name keeps its declaration.
        tables = {n: k for (kind, n), k in names.items() if kind in ("table", "view")}
        for kind, name, table, sql, *_ in rows:
            own = names[kind, name.lower()]
            if kind == "table":
                for row in self.db.execute(f'PRAGMA foreign_key_list("{name}")'):
                    if row[2].lower() in tables:
                        self.pair(own, tables[row[2].lower()])
            elif kind in ("index", "trigger") and sql and table.lower() in tables:
                self.pair(own, tables[table.lower()])
        used = set()

        def note(action, first, second, database, inside):
            table = first if action in (sqlite3.SQLITE_READ, sqlite3.SQLITE_INSERT, sqlite3.SQLITE_UPDATE, sqlite3.SQLITE_DELETE) else None
            if table and inside:
                used.add((inside.lower(), table.lower()))
            return sqlite3.SQLITE_OK

        self.db.set_authorizer(note)
        for kind, name, table, sql, *_ in rows:
            statements = []
            if kind == "view":
                statements = [f'SELECT * FROM "{name}"']
            elif kind == "trigger":
                column = self.db.execute(f'SELECT name FROM pragma_table_info("{table}")').fetchall()
                statements = [f'DELETE FROM "{table}"', f'INSERT INTO "{table}" DEFAULT VALUES']
                statements += [f'UPDATE "{table}" SET "{c[0]}"=NULL' for c in column]
            for statement in statements:
                try:
                    self.db.execute("EXPLAIN " + statement).fetchall()
                except sqlite3.Error as error:
                    if kind == "view":
                        self.unread.add(names[kind, name.lower()])
                        self.errors.append(f"{name}: {error}")
        self.db.set_authorizer(None)
        for inside, table in used:
            own = names.get(("view", inside)) or names.get(("trigger", inside))
            # The table of a trigger is read for OLD and NEW as well.
            if own and table in tables and own != tables[table]:
                self.pair(own, tables[table])


PSQL = []


def judged(config, name):
    project = config[name]
    judge = {"postgres": Postgres, "sqlite": Sqlite}[project["engine"]](project.get("dsn", ""), project.get("before"))
    skip = re.compile(project.get("skip", "(?!)"))
    done = set()
    for pattern in project["files"]:
        for path in sorted(glob.glob(pattern, root_dir=project["repo"], recursive=True), key=natural):
            path = path.replace("\\", "/")
            if skip.search(path) or path in done:
                continue
            done.add(path)
            text = open(os.path.join(project["repo"], path), encoding="utf-8-sig", errors="replace").read()
            for old, new in project.get("replace", []):
                text = re.sub(old, new, text)
            judge.run(path, text)
    judge.close()
    return judge, done


def score(config, name, show, limit):
    project = config[name]
    judge, files = judged(config, name)
    db = sqlite3.connect(project["graph"])
    nodes = {row[0]: row for row in db.execute("SELECT id, kind, name, qualified_name, file_path, start_line, signature FROM nodes WHERE language='sql'")}
    edges = db.execute("SELECT source, target, kind, line FROM edges WHERE kind IN ('references','calls')").fetchall()
    by_name = collections.defaultdict(set)
    for kind, schema, own in judge.known:
        by_name[kind, own].add(schema)

    def renamed(path, name):
        """The name that a table has at the end of its file."""
        text = "\n".join(lines(path))
        found = re.search(rf"alter\s+table\s+(?:if\s+exists\s+)?[\"`]?{re.escape(name)}[\"`]?\s+rename\s+to\s+[\"`]?(\w+)", text, re.I)
        return found[1].lower() if found else name

    def objects(row):
        """The object of the database that a symbol is."""
        _, kind, name, full, path, line, signature = row
        parts = full.lower().split("::")
        if kind == "struct" and ("table", parts[-1]) not in by_name:
            parts[-1] = renamed(path, parts[-1])
        head = (signature or "").lower()
        if kind == "field":
            kinds, parts = ["table", "type"], parts[:-1]
        elif kind == "property":
            if re.match(r"create policy", head):
                kinds, parts = ["policy"], parts[:-2] + [".".join(parts[-2:])]
            elif re.match(r"create", head):
                kinds = ["index"]
            else:
                kinds, parts = ["table"], parts[:-1]
        elif kind == "function":
            kinds = ["function"]
            if re.match(r"create( or replace)?( temp| temporary)?( constraint)? trigger", head):
                kinds, parts = ["trigger"], parts[:-2] + [".".join(parts[-2:])]
            elif re.match(r"create( or replace)? rule", head):
                kinds, parts = ["table"], parts[:-1]
        else:
            kinds = {"struct": ["table", "type"], "variable": ["sequence"]}.get(kind, ["type"])
        for want in kinds:
            schemas = by_name.get((want, parts[-1]), set())
            if not schemas:
                # `ALTER TABLE t ADD c`, where another file gave the table the name t.
                before = {old for new, old in judge.later.items() if new[0] == want and new[2] == parts[-1]}
                if len(before) == 1:
                    return before.pop()
            if len(parts) > 1 and project["engine"] != "sqlite":
                schemas = schemas & {parts[-2]}
            elif "public" in schemas:
                schemas = {"public"}
            if len(schemas) == 1:
                return want, next(iter(schemas)), parts[-1]
        return None

    texts = {}

    def lines(path):
        if path not in texts:
            with open(os.path.join(project["repo"], path), encoding="utf-8", errors="replace") as file:
                texts[path] = file.read().split("\n")
        return texts[path]

    def unseen(source, target, line):
        """What the database does not tell: `CREATE TABLE a AS SELECT`, `x users%ROWTYPE` and texts of EXECUTE that are not constant."""
        if source[1] == "struct":
            head = "\n".join(lines(source[4])[source[5] - 1:source[5] + 3])
            return bool(re.match(r"\s*create\b[^(;]*\btable\b[^(;]*\bas\b", head, re.I))
        if source[1] != "function":
            return False
        text = lines(source[4])
        if re.search(rf"\b{re.escape(target[2])}\b[\w.\"]*\s*%\s*(row)?type", text[line - 1], re.I):
            return True
        statement = "\n".join(text[max(0, line - 60):line]).rstrip("; ").rsplit(";", 1)[-1]
        return bool(re.search(r"\bexecute\b\s*(format\s*\(|'|\$)", statement, re.I))

    counts = collections.Counter()
    lists = collections.defaultdict(list)
    found, wrong = set(), set()
    for source, target, kind, line in edges:
        if source not in nodes or target not in nodes:
            continue
        source, target = nodes[source], nodes[target]
        if source[1] == "file":
            counts["file"] += 1
            continue
        a, b = objects(source), objects(target)
        if a and a == b and source[1] == "function":
            continue  # a rule and its own table
        text = f"{source[4]}:{line} {source[3]} -> {target[3]} ({target[4]}:{target[5]})"
        if source[4] not in files or not a or not b:
            state = "unjudged"
        elif (a, b) in judge.pairs:
            known = {f for f in judge.pairs[a, b] if f}
            state = "confirmed" if not known or target[4] in known else "wrong"
            if state == "wrong":
                text += f" declared in {sorted(known)}"
            else:
                found.add((a, b))
        elif a in judge.unread or a == b or unseen(source, target, line):
            state = "unjudged"
        else:
            state = "wrong"
        if state == "wrong":
            wrong.add((a, b))
        if state == "unjudged" and source[4] not in files:
            state = "elsewhere"
        counts[state] += 1
        lists[state].append(text)
    # What no file declares, such as the sequence of SERIAL, cannot be found.
    declared = {objects(row) for row in nodes.values() if row[1] != "file"}
    for (a, b) in judge.pairs:
        if (a, b) not in found and a != b or (a, b) not in found and a[0] == "table":
            state = "missed" if a in declared and b in declared else "undeclared"
            counts[state] += 1
            lists[state].append(f"{'.'.join(a)} -> {'.'.join(b)}")
    good, bad = len(found), len(wrong)
    total = len(found) + counts["missed"]
    result = {"files": len(files), "pairs": total, "confirmed": good, "wrong": bad, "missed": counts["missed"], "links": counts["confirmed"] + counts["wrong"], "unjudged": counts["unjudged"], "elsewhere": counts["elsewhere"],
              "undeclared": counts["undeclared"], "from_files": counts["file"], "errors": len(judge.errors), "unread_bodies": len(judge.unread),
              "correct": round(100 * good / max(1, good + bad), 2), "found": round(100 * len(found) / max(1, total), 2)}
    print(name, json.dumps(result))
    for state in show or []:
        rows = judge.errors if state == "errors" else sorted(set(lists[state]))
        print(f"-- {state} {len(rows)}")
        print("\n".join(rows[:limit]))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("config")
    parser.add_argument("names", nargs="*")
    parser.add_argument("--list", action="append")
    parser.add_argument("--limit", type=int, default=40)
    parser.add_argument("--out")
    args = parser.parse_args()
    config = json.load(open(args.config, encoding="utf-8"))
    PSQL.extend(config.pop("psql", ["psql"]))
    results = {name: score(config, name, args.list, args.limit) for name in args.names or config}
    if args.out:
        with open(args.out, "w", encoding="utf-8", newline="\n") as out:
            json.dump(results, out, indent=1)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
