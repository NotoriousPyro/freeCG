// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

//! SQL sources with all links that they have. A name without a link is one that the source
//! does not settle, or that is no table, function or type.

use super::super::nodes;
use super::super::uses::tests::{all, index};

fn one(source: &str) -> Vec<String> {
    let found = all(&[("a.sql", source)], "a.sql");
    found.iter().map(|l| l.replace("a.sql:", "")).collect()
}

/// `line kind qualified name` of each declaration.
fn declared(source: &str) -> Vec<String> {
    let files = index(&[("a.sql", source)]);
    let nodes = nodes(files.get("a.sql").unwrap());
    let text = |n: &crate::value::Value, key: &str| n[key].as_str().unwrap_or("-").to_owned();
    nodes
        .filter(|n| n["kind"] != "file")
        .map(|n| {
            format!(
                "{}-{} {} {}",
                n["startLine"],
                n["endLine"],
                text(n, "kind"),
                text(n, "qualifiedName")
            )
        })
        .collect()
}

#[test]
fn declarations_of_postgres() {
    let found = declared(
        "CREATE SCHEMA app;
CREATE TYPE app.status AS ENUM ('new', 'done');
CREATE TYPE pair AS (a int, b text);
CREATE DOMAIN email AS text CHECK (value ~ '@');
CREATE SEQUENCE ids START 1;
CREATE TABLE IF NOT EXISTS app.\"Users\" (
  id bigint PRIMARY KEY,
  price numeric(10, 2) DEFAULT 0,
  key text,
  CONSTRAINT one CHECK (id > 0),
  UNIQUE (id, key)
) PARTITION BY RANGE (id);
CREATE UNIQUE INDEX CONCURRENTLY by_key ON app.\"Users\" (key);
CREATE INDEX ON app.\"Users\" (id);
CREATE OR REPLACE VIEW v AS SELECT 1;
CREATE MATERIALIZED VIEW m AS SELECT 1 WITH NO DATA;
CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS $$
  SELECT 1; SELECT 2;
$$;
CREATE PROCEDURE p() LANGUAGE plpgsql AS $x$ BEGIN END $x$;
CREATE TRIGGER t BEFORE UPDATE ON app.\"Users\" FOR EACH ROW EXECUTE FUNCTION f();
CREATE POLICY own ON v USING (true);
CREATE TEMP TABLE gone (a int);
CREATE EXTENSION pgcrypto;
",
    );
    assert_eq!(
        found,
        [
            "1-1 namespace app",
            "2-2 enum app::status",
            "2-2 enum_member app::status::new",
            "2-2 enum_member app::status::done",
            "3-3 struct pair",
            "3-3 field pair::a",
            "3-3 field pair::b",
            "4-4 type_alias email",
            "5-5 variable ids",
            "6-12 struct app::Users",
            "7-7 field app::Users::id",
            "8-8 field app::Users::price",
            "9-9 field app::Users::key",
            "13-13 property app::by_key",
            "15-15 struct v",
            "16-16 struct m",
            "17-19 function f",
            "20-20 function p",
            "21-21 function app::Users::t",
            "22-22 property v::own",
        ]
    );
}

#[test]
fn signature_and_comment() {
    let files = index(&[(
        "a.sql",
        "-- unrelated\n\n-- Adds a user.\n-- Twice.\nCREATE OR REPLACE FUNCTION add_user(\n  name text -- the name\n) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;\nCREATE TABLE t (a int);\n",
    )]);
    let found: Vec<_> = nodes(files.get("a.sql").unwrap()).collect();
    assert_eq!(
        found[1]["signature"],
        "CREATE OR REPLACE FUNCTION add_user( name text ) RETURNS int LANGUAGE sql"
    );
    assert_eq!(found[1]["docstring"], "Adds a user.\nTwice.");
    assert_eq!(found[2]["signature"], "CREATE TABLE t");
    assert_eq!(found[3]["signature"], "a int");
}

#[test]
fn foreign_keys_types_and_defaults() {
    let found = one("CREATE TYPE status AS ENUM ('a');
CREATE SEQUENCE ids;
CREATE FUNCTION make_id() RETURNS text LANGUAGE sql AS $$ SELECT 'x' $$;
CREATE TABLE parent (
  id text DEFAULT make_id() PRIMARY KEY,
  up text REFERENCES parent(id)
);
CREATE TABLE child (
  n int DEFAULT nextval('ids'::regclass),
  status status NOT NULL,
  parent text NOT NULL REFERENCES parent ON DELETE CASCADE,
  other text,
  FOREIGN KEY (other) REFERENCES public.parent (id)
);
CREATE TABLE late (parent text);
ALTER TABLE ONLY late ADD CONSTRAINT fk FOREIGN KEY (parent) REFERENCES parent(id);
CREATE INDEX i ON late (parent);
");
    assert_eq!(
        found,
        [
            "10 child > status",
            "11 child > parent",
            "13 child > parent",
            "16 late > parent",
            "17 i > late",
            "5 parent > make_id",
            "6 parent > parent",
            "9 child > ids",
        ]
    );
}

#[test]
fn queries_name_tables_but_not_aliases_or_columns() {
    let found = one("CREATE TABLE users (id int, orders int);
CREATE TABLE orders (id int, users int);
CREATE TABLE items (id int);
CREATE TABLE logs (id int);
CREATE VIEW a AS SELECT orders.id, users FROM users orders;
CREATE VIEW b AS WITH users AS (SELECT * FROM orders) SELECT * FROM users;
CREATE VIEW c AS WITH users AS (SELECT * FROM users) SELECT * FROM users;
CREATE VIEW d AS WITH RECURSIVE items AS (SELECT 1 UNION SELECT id FROM items) SELECT * FROM items;
CREATE VIEW e AS SELECT * FROM (SELECT 1 FROM logs) users, orders AS items JOIN (items i CROSS JOIN logs) ON true;
CREATE VIEW f AS SELECT extract(year FROM logs), a IS DISTINCT FROM logs FROM users;
CREATE VIEW g AS SELECT (WITH logs AS (SELECT 1) SELECT 1 FROM logs) FROM logs;
CREATE VIEW h AS SELECT 'FROM logs' AS \"logs\" -- FROM logs
  FROM /* logs, */ users;
CREATE VIEW i AS SELECT 1 FROM users UNION ALL SELECT 2 FROM orders WHERE EXISTS (SELECT 1 FROM items);
");
    assert_eq!(
        found,
        [
            "10 f > users",
            "11 g > logs",
            "13 h > users",
            "14 i > items",
            "14 i > orders",
            "14 i > users",
            "5 a > users",
            "6 b > orders",
            "7 c > users",
            "9 e > items",
            "9 e > logs",
            "9 e > orders",
        ]
    );
}

#[test]
fn bodies_of_postgres() {
    let found = one("CREATE TABLE users (id int);
CREATE TABLE log (id int);
CREATE TABLE old_users (id int);
CREATE FUNCTION inner_one(a int, b int DEFAULT 1) RETURNS int LANGUAGE sql AS 'SELECT 1 FROM users WHERE ''x'' = ''y''';
CREATE FUNCTION work(who users, log text) RETURNS SETOF users AS $body$
DECLARE
  one users%ROWTYPE;
  two log.id%TYPE;
  users int := inner_one(1);
BEGIN
  SELECT id INTO old_users FROM users WHERE id = 1;
  CREATE TEMP TABLE log AS SELECT 1;
  INSERT INTO log SELECT 1;
  UPDATE users SET id = 2 WHERE id = who.id;
  DELETE FROM users USING old_users WHERE true;
  PERFORM inner_one(1, 2);
  PERFORM inner_one(1, 2, 3);
  EXECUTE 'DELETE FROM users';
  IF x IS DISTINCT FROM users THEN RAISE NOTICE 'log'; END IF;
  FOR one IN SELECT * FROM users LOOP END LOOP;
  RETURN QUERY SELECT * FROM users;
END $body$ LANGUAGE plpgsql;
CREATE FUNCTION other() RETURNS text LANGUAGE plpython3u AS $$ x = 'SELECT 1 FROM users' $$;
CREATE FUNCTION tr() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN INSERT INTO log VALUES (new.id); RETURN new; END $$;
CREATE TRIGGER t AFTER INSERT OR UPDATE OF id ON users FOR EACH ROW WHEN (new.id > 0) EXECUTE PROCEDURE tr('a');
CREATE RULE r AS ON INSERT TO users DO INSTEAD INSERT INTO @extschema@.log VALUES (1);
CREATE FUNCTION run() RETURNS void LANGUAGE plpgsql AS $$ BEGIN
  EXECUTE format('SELECT 1 FROM %I JOIN users%s ON ''a'' = ''b'' JOIN old_users ON true', x);
  EXECUTE 'SELECT 1 FROM users' || x || ' JOIN log';
  EXECUTE $q$ DELETE FROM log $q$ USING x;
END $$;
");
    assert_eq!(
        found,
        [
            "11 work > users",
            "14 work > users",
            // `old_users` is a variable in line 11, so line 15 says nothing certain.
            "15 work > users",
            "16 work > inner_one",
            // In a text that is run.
            "18 work > users",
            "20 work > users",
            "21 work > users",
            "24 tr > log",
            "25 t > tr",
            "25 t > users",
            "26 r > log",
            "26 r > users",
            "28 run > old_users",
            "30 run > log",
            "4 inner_one > users",
            "5 work > users",
            "7 work > users",
            // There is a temporary `log` in the body, so line 8 is left out as well.
            "9 work > inner_one",
        ]
    );
}

#[test]
fn overloads_need_the_number_of_arguments() {
    let found = one(
        "CREATE FUNCTION f(a int) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION f(a int, b int) RETURNS int LANGUAGE sql AS $$ SELECT f(a) $$;
CREATE FUNCTION g(a int) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;
CREATE FUNCTION g(a text) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;
CREATE VIEW v AS SELECT f(1, 2), g(1);
",
    );
    assert_eq!(found, ["2 f > f", "5 v > f"]);
}

#[test]
fn sql_server() {
    let found = one("USE [Shop]
GO
IF NOT EXISTS (SELECT * FROM sys.objects WHERE name = 'Users')
BEGIN
CREATE TABLE [dbo].[Users] ([Id] INT IDENTITY(1,1) NOT NULL, [Boss] INT CONSTRAINT fk REFERENCES [dbo].[Users]([Id]))
END
GO
CREATE TABLE Orders (Id int, UserId int)
ALTER TABLE [Orders] WITH CHECK ADD CONSTRAINT [FK] FOREIGN KEY([UserId]) REFERENCES [dbo].[Users] ([Id])
GO
CREATE FUNCTION dbo.Total (@id int) RETURNS int AS
BEGIN
  DECLARE @t TABLE (a int);
  INSERT INTO @t SELECT Id FROM Orders;
  RETURN (SELECT COUNT(*) FROM @t)
END
GO
CREATE OR ALTER PROC dbo.Work @id int = 1, @name nvarchar(20) OUTPUT AS
  SELECT * INTO #Orders FROM Orders o WITH (NOLOCK)
  SELECT dbo.Total(1) FROM #Orders
  UPDATE u SET u.Id = 1 FROM dbo.Users u INNER JOIN Orders ON 1 = 1
  DELETE Orders WHERE Id = 1
  MERGE INTO dbo.Users AS t USING Orders AS s ON t.Id = s.Id WHEN MATCHED THEN UPDATE SET Id = 1;
  IF 1 = 1 BEGIN EXEC @id = dbo.Total 1 END
  EXEC dbo.Missing
GO
CREATE TRIGGER dbo.Watch ON dbo.Orders AFTER INSERT, UPDATE AS
BEGIN SET NOCOUNT ON; INSERT Users (Id) SELECT Id FROM inserted END
GO
EXEC dbo.Work 1
IF 1 = 1 EXEC dbo.sp_executesql @statement = N'CREATE VIEW dbo.Late AS SELECT ''a'' AS a FROM Orders'
GO
ALTER PROCEDURE dbo.Work AS EXEC dbo.Total
GO
CREATE PROC dbo.Last AS EXEC dbo.Work
");
    assert_eq!(
        found,
        [
            "14 Total > Orders",
            "19 Work > Orders",
            "20 Work > dbo::Total",
            "21 Work > Orders",
            "21 Work > dbo::Users",
            "22 Work > Orders",
            "23 Work > Orders",
            "23 Work > dbo::Users",
            "24 Work > dbo::Total",
            "27 Watch > Orders",
            "28 Watch > dbo::Users",
            "31 Late > Orders",
            "33 Work > dbo::Total",
            "35 Last > dbo::Work",
            "5 Users > dbo::Users",
            "9 Orders > dbo::Users",
        ]
    );
}

#[test]
fn mysql_and_sqlite() {
    let found = one("CREATE TABLE `users` (`id` int, `key` varchar(9), KEY `by_key` (`key`), INDEX (`id`)) ENGINE=InnoDB;
CREATE TABLE `log` (`text` varchar(9) DEFAULT 'it\\'s; CREATE TABLE no (a int)', FOREIGN KEY (`x`) REFERENCES `users` (`id`)); # users
DELIMITER $$
CREATE DEFINER=`root`@`localhost` PROCEDURE `work`(IN `a` INT)
BEGIN
  DECLARE total INT DEFAULT 0;
  SELECT COUNT(*) INTO total FROM `users`;
  IF total > 0 THEN REPLACE INTO log VALUES (1); END IF;
  CALL other(1);
END$$
CREATE PROCEDURE other(a INT) UPDATE users u JOIN log l ON 1 = 1 SET u.id = 1$$
DELIMITER ;
/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `after_user` AFTER INSERT ON `users` FOR EACH ROW BEGIN INSERT INTO log VALUES (1); END */;
CREATE TRIGGER short BEFORE DELETE ON log FOR EACH ROW SET @x = 1;
CREATE VIEW `v` AS select `users`.`id` AS `id` from (`users` join `log` on(`users`.`id` = `log`.`text`));
");
    assert_eq!(
        found,
        [
            "11 other > log",
            "11 other > users",
            "13 after_user > log",
            "13 after_user > users",
            "14 short > log",
            "15 v > log",
            "15 v > users",
            "2 log > users",
            "7 work > users",
            "8 work > log",
            "9 work > other",
        ]
    );
    let found = one(
        "CREATE TABLE a (key TEXT PRIMARY KEY, rows INTEGER) WITHOUT ROWID;
CREATE VIRTUAL TABLE a_fts USING fts5(key, content='a', tokenize = 'porter');
CREATE TRIGGER a_ai AFTER INSERT ON a WHEN new.key IS NOT NULL BEGIN
  INSERT INTO a_fts(rowid, key) VALUES (new.rowid, CASE WHEN 1 THEN 2 ELSE 3 END);
  DELETE FROM a WHERE key = old.key;
END;
CREATE TRIGGER a_au AFTER UPDATE ON a BEGIN UPDATE OR IGNORE a SET rows = 1; END;
CREATE VIEW v AS SELECT * FROM a_fts;
",
    );
    assert_eq!(
        found,
        [
            "3 a_ai > a",
            "4 a_ai > a_fts",
            "5 a_ai > a",
            "7 a_au > a",
            "8 v > a_fts",
        ]
    );
}

#[test]
fn spanner_and_bigquery() {
    let source = "CREATE TABLE Singers (
  Id INT64 NOT NULL,
  Tags ARRAY<STRUCT<a INT64, b STRING(9)>>,
) PRIMARY KEY (Id);
CREATE TABLE Albums (Id INT64, CONSTRAINT FK FOREIGN KEY (Id) REFERENCES Singers (Id)) PRIMARY KEY (Id),
  INTERLEAVE IN PARENT Singers ON DELETE CASCADE;
CREATE OR REPLACE VIEW `shop.data.v` AS SELECT t.a FROM `shop.data.Singers` s, s.Tags t JOIN Albums USING (Id);
CREATE INDEX AlbumsById ON Albums(Id) STORING (Name);
";
    assert_eq!(
        one(source),
        [
            "5 Albums > Singers",
            "6 Albums > Singers",
            "7 v > Albums",
            "8 AlbumsById > Albums",
        ]
    );
    assert_eq!(
        declared(source)[..3],
        [
            "1-4 struct Singers",
            "2-2 field Singers::Id",
            "3-3 field Singers::Tags"
        ]
    );
}

#[test]
fn broken_statements_stay_alone() {
    let found = declared(
        "CREATE TABLE a (x int, y text DEFAULT 'it;
CREATE TABLE b (x int);
CREATE TABLE c ((((;
CREATE FUNCTION d( RETURNS int AS $$ never closed
CREATE TABLE e (x int)
CREATE TRIGGER f AFTER INSERT ON a BEGIN SELECT CASE;
CREATE VIEW g AS SELECT (1;
/* never closed
{% if x %} SELECT {{ x }} FROM {{ ref('b') }} {% endif %}
CREATE FROB h; @@@ ]]]] )))) END END;
CREATE TABLE {{ schema }}.i (x int);
CREATE TABLE
",
    );
    let found: Vec<_> = found
        .iter()
        .filter(|f| !f.contains("field"))
        .map(|f| f.split_once(' ').unwrap().1)
        .collect();
    assert_eq!(
        found,
        [
            "struct a",
            "struct b",
            "struct c",
            "function d",
            "struct e",
            "function a::f",
            "struct g",
            "struct i"
        ]
    );
}

#[test]
fn rows_of_a_dump_are_skipped() {
    let found = one("CREATE TABLE public.a (id int);
CREATE FUNCTION make() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;
COPY public.a (id) FROM stdin;
1\tCREATE TABLE no (x int); it's
\\.

INSERT INTO a VALUES (1, 'a'), (make(), 'b');
SELECT pg_catalog.set_config('search_path', 'app', false);
CREATE TABLE b (id int REFERENCES public.a);
");
    // The file names `make` as well, but it is declared here.
    assert_eq!(found, ["9 b > public::a"]);
}

#[test]
fn nearest_files_and_migrations() {
    let links = |from: &str| {
        all(
            &[
                ("db/mysql/schema.sql", "CREATE TABLE users (id int);"),
                ("db/pg/schema.sql", "CREATE TABLE users (id int);"),
                ("db/pg/views.sql", "CREATE VIEW v AS SELECT * FROM users;"),
                ("db/all.sql", "SELECT * FROM users;"),
                ("m/001_a.up.sql", "CREATE TABLE t (id int); CREATE FUNCTION f() RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;"),
                ("m/001_a.down.sql", "DROP TABLE t;"),
                ("m/002_b.up.sql", "CREATE VIEW w AS SELECT f() FROM t;"),
                ("m/002_b.down.sql", "CREATE TABLE t (old int);"),
                ("m/010_c.up.sql", "CREATE OR REPLACE FUNCTION f() RETURNS int LANGUAGE sql AS $$ SELECT 2 $$; CREATE TABLE IF NOT EXISTS t (id int);"),
                ("m/011_d.up.sql", "ALTER TABLE t ADD COLUMN u int REFERENCES t2; ALTER TABLE t RENAME TO t3;"),
                ("m/012_e.up.sql", "CREATE TABLE t2 (id int); CREATE VIEW x AS SELECT * FROM t3; ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY (id) REFERENCES t2;"),
            ],
            from,
        )
    };
    assert_eq!(links("db/pg/views.sql"), ["1 v > db/pg/schema.sql:users"]);
    assert_eq!(links("db/all.sql"), [""; 0]);
    assert_eq!(
        links("m/002_b.up.sql"),
        ["1 w > m/001_a.up.sql:t", "1 w > m/010_c.up.sql:f"]
    );
    assert_eq!(
        links("m/001_a.down.sql"),
        ["1 001_a.down.sql > m/001_a.up.sql:t"]
    );
    assert_eq!(
        links("m/011_d.up.sql"),
        [
            "1 011_d.up.sql > m/001_a.up.sql:t",
            "1 u > m/012_e.up.sql:t2"
        ]
    );
    assert_eq!(
        links("m/012_e.up.sql"),
        [
            "1 012_e.up.sql > m/001_a.up.sql:t",
            "1 fk > m/012_e.up.sql:t2",
            "1 x > m/001_a.up.sql:t",
        ]
    );
}

#[test]
fn renamed_tables() {
    let found = one("CREATE TABLE a (id int);
CREATE TABLE child (id int REFERENCES a);
CREATE TABLE a_new (id int, b int);
DROP TABLE a;
ALTER TABLE a_new RENAME TO a;
CREATE TABLE late (id int REFERENCES a);
ALTER TABLE late RENAME id TO b;
ALTER TABLE late RENAME COLUMN b TO c;
CREATE VIEW v AS SELECT * FROM late;
");
    assert_eq!(found, ["2 child > a", "6 late > a_new", "9 v > late"]);
}

#[test]
fn migrations_that_undo_and_replace() {
    let links = |from: &str| {
        all(
            &[
                ("m/01_a/up.sql", "CREATE TABLE user_ (id int); CREATE TABLE liked (id int); CREATE FUNCTION f(a int, b text) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;"),
                ("m/02_b/up.sql", "CREATE VIEW early AS SELECT f(1, 'x') FROM liked;"),
                ("m/03_c/up.sql", "CREATE OR REPLACE FUNCTION f(x int, y text) RETURNS int LANGUAGE sql AS $$ SELECT 2 $$;"),
                ("m/04_d/up.sql", "ALTER TABLE user_ RENAME TO person; DROP FUNCTION f(int, b text); CREATE FUNCTION f(a text, b text) RETURNS int LANGUAGE sql AS $$ SELECT 3 $$;"),
                ("m/04_d/down.sql", "ALTER TABLE person RENAME TO user_;"),
                ("m/05_e/up.sql", "CREATE TABLE son (id int REFERENCES person); CREATE VIEW late AS SELECT f('a', 'b') FROM liked; DROP VIEW late; DROP TABLE liked; DROP FUNCTION f;"),
                ("m/05_e/down.sql", "CREATE TABLE liked (old int);"),
            ],
            from,
        )
    };
    assert_eq!(
        links("m/02_b/up.sql"),
        ["1 early > m/01_a/up.sql:liked", "1 early > m/03_c/up.sql:f"]
    );
    let late = links("m/05_e/up.sql");
    for link in [
        "1 son > m/01_a/up.sql:user_",
        "1 late > m/01_a/up.sql:liked",
        "1 late > m/04_d/up.sql:f",
    ] {
        assert!(late.iter().any(|l| l == link), "{late:?}");
    }
}

#[test]
fn table_as_a_query_and_states_of_aggregates() {
    let found = one("CREATE TABLE a (id int);
CREATE DOMAIN \"text/plain\" AS text;
CREATE FUNCTION step(x text, y a) RETURNS text LANGUAGE sql AS $$ SELECT 'x' $$;
CREATE VIEW v AS TABLE a;
CREATE VIEW w AS WITH c AS (TABLE a) TABLE c;
CREATE AGGREGATE agg (a) (SFUNC = step, STYPE = \"text/plain\");
");
    assert_eq!(
        found,
        [
            "3 step > a",
            "4 v > a",
            "5 w > a",
            "6 agg > a",
            "6 agg > step",
            "6 agg > text/plain"
        ]
    );
}

#[test]
fn schemas_tell_tables_apart() {
    let found = one("CREATE TABLE a.t (id int);
CREATE TABLE b.t (id int);
CREATE TABLE b.only (id int);
CREATE VIEW v AS SELECT 1 FROM t, only, a.t x, c.t, information_schema.t;
CREATE VIEW b.w AS SELECT 1 FROM t;
SET search_path = b, public;
CREATE VIEW x AS SELECT 1 FROM t;
CREATE FUNCTION f() RETURNS int LANGUAGE sql SET search_path = a AS $$ SELECT 1 FROM t $$;
");
    assert_eq!(
        found,
        ["4 v > a::t", "5 w > b::t", "7 x > b::t", "8 f > a::t",]
    );
}

/// Cut and mix a source in many ways. Nothing may panic, and nothing may take long.
#[test]
fn damaged_sources() {
    let source = "CREATE TABLE `a`.\"é\" (x int[] DEFAULT 'it''s', \"y\" ARRAY<b>, [z] int REFERENCES a.b(x));
/*!50001 CREATE*/ -- é
DELIMITER $$
CREATE FUNCTION f(a int = 1, OUT b text) RETURNS TABLE (x int) AS $q$ DECLARE v a%ROWTYPE; BEGIN
EXECUTE format('SELECT ''1'' FROM b', 1) || 2; END $q$ LANGUAGE plpgsql $$
DELIMITER ;
WITH RECURSIVE x(a) AS (SELECT 1 UNION SELECT * FROM x), y AS (SELECT 1) SELECT {{ z }} FROM x, a.b AS c;
ALTER TABLE a.b ADD (c int, d int), RENAME TO e;
CREATE TRIGGER t ON a AFTER INSERT AS BEGIN CASE WHEN 1 THEN 2 END END
GO
COPY a FROM stdin;
1\t2
\\.
CREATE TYPE m AS ENUM ('a', 'b'); DROP FUNCTION f(int), g; MERGE INTO a USING b ON 1;
";
    let marks: Vec<usize> = source.char_indices().map(|(at, _)| at).collect();
    let mut seed = 7u64;
    let mut next = |below: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 33) as usize % below
    };
    for round in 0..4000 {
        let (mut a, mut b) = (marks[next(marks.len())], marks[next(marks.len())]);
        if a > b {
            (a, b) = (b, a);
        }
        let text = match round % 3 {
            0 => source[a..].to_owned(),
            1 => format!("{}{}", &source[..a], &source[b..]),
            _ => format!("{}{}{}", &source[b..], &source[a..b], &source[..a]),
        };
        index(&[("a.sql", &text)]);
    }
}

#[test]
fn repeated_pieces_take_linear_time() {
    let pieces = [
        "/* ",
        "/* /* */ ",
        "'a\nx ",
        "$a$ ",
        "$$ x $$ y",
        "CREATE FUNCTION f(",
        "(",
        "a.b.",
        "SELECT * FROM (",
        "WITH a AS (SELECT * FROM a UNION ",
        "{{ a ",
        "[a ",
        "EXECUTE 'a' ",
        "CREATE TRIGGER a AFTER INSERT ON t BEGIN ",
        "CREATE TABLE t(a int);DROP TABLE t;",
        "CREATE PROCEDURE f AS BEGIN\n",
        "COPY t FROM stdin;\n",
        "DO $a$ ",
        "create or replace ",
        "/*c*/ create table a(x int);",
        "SELECT 1 FROM t a;",
        "\\ ",
        "` ",
        "\" ",
        "alter table ",
    ];
    for piece in pieces {
        let files = index(&[("a.sql", &piece.repeat(100_000 / piece.len()))]);
        super::super::resolve(&files);
    }
}
