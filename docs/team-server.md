# Run a team server

A team server shares the graphs of committed code. Private edits never leave a developer's machine. You do not need it to use freeCG alone.

The graphs are files in one directory, so nothing else has to run. [PostgreSQL](#postgresql) is an option for heavier use. freeCG 1.1 and older need it.

The steps were run on Linux and Windows on one machine, not between two. [Scripts and results](../baseline/drills/README.md). The [server reference](../rust/server/README.md) has the protocol and all settings.

| Part | Job |
| --- | --- |
| `freecg-server` | Answers clients |
| `freecg-ingest` | Publishes one commit, then ends |
| The store, a directory | Holds the graphs |
| `freecg` on each developer's machine | Client with its own token |

## Before you start

- The programs are in the [release archive](https://github.com/getfreecg/freeCG/releases).
- The store needs a local disk. SQLite cannot lock files reliably on a network share. A path that starts with `\\` is refused, but a mounted share is not recognised.
- Other machines reach the server only with TLS. It needs a certificate, see [Other machines](#other-machines).

## Deploy

Create an empty directory for the store that only the account of the server and the publisher can read. It holds the graph and, for each word, how often it is in which file. Clients never receive these counts. YAML, JSON and properties files are not counted. Set these for the server and start it. Only its account may read them.

| Variable | Value |
| --- | --- |
| `FREECG_STORE` | Absolute path of the store. With PostgreSQL, `FREECG_DATABASE` in its place |
| `FREECG_TOKENS` | Path of the token file |
| `FREECG_GRANTS` | Path of the grant file |
| `FREECG_BODIES` | Optional. Absolute path of the source directory |
| `FREECG_TLS_CERT`, `FREECG_TLS_KEY` | Paths of the certificate chain and its key, as PEM. Both or none |
| `FREECG_CONNECTIONS` | Optional. Clients that are served at the same time, 32 without a value, at most 256 |
| `FREECG_ANSWERS_MB` | Optional. Memory for answers that are given again to the same question, 64 without a value. 0 turns it off |

```sh
freecg-server --listen 7000
```

A port alone means 127.0.0.1. It prints its port when it is ready. `--listen 0` picks a free one. There is no service file. Use the service manager of your system to start it again after a failure.

## Other machines

With a certificate the server can listen on any address:

```sh
export FREECG_TLS_CERT=/etc/freecg/cert.pem FREECG_TLS_KEY=/etc/freecg/key.pem
freecg-server --listen 0.0.0.0:7000
```

Clients then name the server:

```sh
freecg list --server graphs.example.com:7000
freecg dashboard --server graphs.example.com:7000
```

- `--server HOST:PORT` always uses TLS. The client checks that the certificate is valid now, is for `HOST` and comes from an authority that its system trusts. Only then does it send the token. This check cannot be turned off.
- With an authority of your own, give its PEM file: `--ca ca.pem`. Then only that file is trusted.
- The server refuses to start on any other address than loopback without a certificate. With a certificate it uses TLS on loopback as well, so use `--server 127.0.0.1:7000` there and not `--port`.
- **Renewal** needs no restart. Replace both files. The next connection gets the new certificate. If the files do not fit together, the server keeps the old one and says so on standard error.
- Only the account of the server may read the key.
- TLS 1.2 and 1.3 are used. The key exchange does not resist quantum computers: who records traffic today may read it in the future.
- Open the port only to the networks of your team. A client that sends nothing is closed after ten seconds and does not hold up others, but the server has no protection against a flood of connections.

For a trial, this makes a certificate that is its own authority. Copy `cert.pem` to the clients and pass it to `--ca`.

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 90 \
  -subj /CN=freecg -addext "subjectAltName=DNS:graphs.example.com" \
  -addext "basicConstraints=critical,CA:FALSE" -out cert.pem -keyout key.pem
```

## Tokens and grants

- A token is 64 lowercase hex characters from 32 random bytes, for example from `openssl rand -hex 32`.
- The token file maps the SHA-256 of a token to a name: `{"<sha256>": "alice"}`. Get it with `printf %s "$TOKEN" | sha256sum`.
- The grant file maps a name to repositories: `{"alice": ["shop"], "bob": [{"repository": "shop", "source": true}]}`. Only `bob` may read source.
- Write a new file beside the old one and rename it over it. The server reads both files for every request, so no restart is needed.
- **Revoke** a token by removing its line. The next request fails, also on an open connection. Graphs that were already fetched stay with the client.

Clients put their token in `FREECG_TOKEN`:

```sh
freecg list --port 7000
freecg dashboard --server 7000
```

More client commands are in the [command line guide](../rust/cli/README.md#server-and-offline-use).

## Publish

`freecg-ingest` reads a checkout on the host. It does not fetch from Git.

- Create four directories first: checkout, `cache`, `scratch` and, for source, `bodies`. Use absolute paths.
- Set `FREECG_STORE` to the same directory as for the server, and `FREECG_SOURCES` to a private file:

```json
{"shop": {"checkout": "/srv/shop", "cache": "/srv/cache", "scratch": "/srv/scratch", "bodies": "/srv/bodies",
  "publisher_sha256": "<sha256 of the publisher token>", "commit": "<full commit>", "expected": 0, "generation": 1}}
```

Then send the same facts as one line on standard input:

```sh
echo '{"token":"<publisher token>","repository":"shop","commit":"<full commit>","expected":0,"generation":1}' | freecg-ingest
```

- `expected` is the visible generation, 0 for a new repository. `generation` is higher than every number used before for this repository, also after a rollback.
- Update the file for every publication. HEAD of the checkout must be that commit.
- Sending the same job again is safe. The answer then says `"replay":true`.
- `publish: Conflict` means that `expected` is not the visible generation, or that this number or a higher one was used before.
- Each generation is a file of its own with the whole graph. The newest ten stay. `FREECG_KEEP` changes that number, and 0 keeps all.
- Clients keep getting answers while a publication runs.
- Use a publisher token of its own.

## Containers

There is no published image. The [Dockerfile](../rust/server/Dockerfile) puts the programs of a release for Linux into one for the server and one for the publisher. Save it, unpack the archive, and build in the unpacked folder:

```sh
docker build -f ../Dockerfile --target server -t freecg-server .
docker build -f ../Dockerfile --target publisher -t freecg-ingest .
```

Put `tokens.json`, `grants.json`, `cert.pem` and `key.pem` in a folder that user 65532 can read. The store is a volume.

```sh
docker run -d --name freecg --read-only --cap-drop ALL --security-opt no-new-privileges \
  -p 7000:7000 -v freecg-store:/data/store -v /etc/freecg:/config:ro freecg-server
```

- It runs as user 65532 and writes nothing outside the volume. A certificate is required, as other addresses than loopback need one.
- Mount the folder and not the single files, or the container does not see a file that was replaced.
- The health check asks if the server answers. It does not test tokens or the store.
- Other commands go after the image name: `docker exec freecg /usr/local/bin/freecg-server status`.

Publish with the same volume. In `sources.json`, use the paths in the container: `/checkout`, `/data/work/cache` and `/data/work/scratch`. Create those two folders once, in a volume of their own.

```sh
docker run --rm --entrypoint mkdir -v freecg-work:/data/work freecg-ingest -p /data/work/cache /data/work/scratch
echo "$JOB" | docker run -i --rm --read-only --cap-drop ALL --tmpfs /tmp \
  -v freecg-store:/data/store -v freecg-work:/data/work -v /srv/shop:/checkout:ro \
  -v /etc/freecg-publisher:/publisher:ro -e FREECG_SOURCES=/publisher/sources.json freecg-ingest
```

## Sizing

Both kinds of store, with the same clients on one PC that also did other work. 40% of the requests were searches, most of them for names that do not exist, which are the slowest. Medians of three rounds of 5 or 6 seconds.

| | Clients | Files | PostgreSQL |
| --- | ---: | ---: | ---: |
| This repository, 1,296 files | 1 | 528 per second | 222 |
| | 4 | 1,440 | 721 |
| | 8 | 2,253 | 1,342 |
| | 4, during a publication | 895 | 531 |
| TypeORM, 3,676 files | 1 | 357 | 180 |
| | 4 | 1,028 | 611 |
| | 8 | 1,545 | 957 |

| This repository | Files | PostgreSQL |
| --- | ---: | ---: |
| Publish a commit with one new file | 1.4 s | 2.0 s |
| 20 more generations, each with one new file | 417 MB | 0.1 MB |

- **Files need more disk.** Plan the size of one graph (21 MB here, 29 MB for TypeORM) times the generations that you keep, and as much again for a moment while you publish.
- Repeat it with `baseline/drills/store.py`. We did not find a load that files cannot take, and [64 clients](#many-clients-and-tls) only waited longer.

### Many clients and TLS

A store of files with this repository, `FREECG_CONNECTIONS=64`. Server and clients shared six threads of a Windows PC in use, so compare the rows with each other and not with the tables above. Medians of five rounds, made with `baseline/drills/servers.py`. Rounds of the same row differed by up to a factor of three.

| Clients | | Answers per second | Median | 95th percentile | Peak memory |
| ---: | --- | ---: | ---: | ---: | ---: |
| 8 | without TLS | 906 | 1.1 ms | 32 ms | 70 MB |
| | with TLS | 773 | 1.4 ms | 38 ms | 71 MB |
| 32 | without TLS | 906 | 32 ms | 67 ms | 122 MB |
| | with TLS | 932 | 31 ms | 67 ms | 104 MB |
| 64 | without TLS | 941 | 65 ms | 103 ms | 97 MB |
| | with TLS | 877 | 70 ms | 105 ms | 94 MB |
| 8, a new connection for each question | without TLS | 724 | 4.3 ms | 33 ms | 51 MB |
| | with TLS | 532 | 9.5 ms | 35 ms | 52 MB |
| 32, the same | without TLS | 682 | 44 ms | 77 ms | 82 MB |
| | with TLS | 500 | 60 ms | 100 ms | 56 MB |
| 64, the same | without TLS | 594 | 100 ms | 147 ms | 98 MB |
| | with TLS | 549 | 112 ms | 200 ms | 57 MB |

- More clients do not get more answers once the processors are busy. They wait longer. Nobody was turned away.
- TLS costs most for a new connection, which is what each `freecg` command opens.

### PostgreSQL alone

One trial run, with PostgreSQL, server and publisher held together to 2 CPUs and 4 GB. The repository was this one: 1,282 files, 23,226 symbols, 95,210 links.

| Clients | Answers per second | Median | 95th percentile | Errors |
| --- | ---: | ---: | ---: | ---: |
| 1 | 348 | 1.8 ms | 10.3 ms | 0 |
| 4 | 1,146 | 1.4 ms | 16.3 ms | 0 |
| 8 | 1,138 | 3.3 ms | 32.5 ms | 0 |
| 12 | 1,156 | 3.1 ms | 32.1 ms | 0 |
| 4, during a publication | 905 | 1.6 ms | 20.0 ms | 4, one for each client when the generation changed |

- Both CPUs were busy from four clients on. Searches are the slowest requests.
- Memory peaked at 662 MB with file cache. The server process itself used 172 MB.
- The first publication took 6.4 seconds. One with a single new file took 5.3 seconds beside four busy clients.
- The machine had other work, so treat these as trial numbers.

Limits to plan for:

- The server serves 32 connections at a time, 256 requests each. `FREECG_CONNECTIONS` changes that. Up to 32 more can arrive or wait for their turn, at most three seconds each. It closes any others.
- A client that is turned away must try again. `freecg` opens a new connection for each question. A download uses one for up to 250 parts.
- Keep the connection limit of `freecg_reader` at eight per running server. All clients of a server share these eight.
- A graph over 64 MB cannot be fetched. This one was 35 MB.

What a publication costs, measured with PostgreSQL 17 on a workstation with 24 CPUs. TypeORM is a repository of 3,620 files. Written means log and table files together. The time includes reading the changed files.

| TypeORM | Time | In the transaction | Written | Database after it |
| --- | ---: | ---: | ---: | ---: |
| First publication | 4.5 s | 1.4 s | 347 MB | 104 MB |
| Commit that changes one file | 2.4 s | 0.1 s | 2 MB | 104 MB |
| Commit that changes 50 files | 2.8 s | 0.3 s | 53 MB | 107 MB |
| 20 generations, mostly of one file | | | | 108 MB |

Before migration 5 every generation was a full copy. Twenty of them took 2.2 GB, and a commit that changes one file took 6.7 s and wrote 482 MB.

## Monitor

The server writes a line to standard error for each request it rejects, with the operation, the name behind the token and the reason. It never writes the token. The client only learns that it was rejected. Successful requests are not logged.

- Give a monitor its own token and run `freecg list` with `--port` or `--server`. It fails if the server, the token files or the store do not work.
- `freecg-server health 7000` fails if no server answers there. It needs no token and does not test the store.
- Watch the process, free disk space and the exit status of `freecg-ingest`. Its reason is on standard error.
- `freecg-server status` lists all generations with commit, size and time. `freecg-server check` compares every file with its checksum from the publication. Both need only `FREECG_STORE` and can run beside the server.

With PostgreSQL:

```sql
SELECT repository, visible_generation, to_timestamp(published_at / 1000) FROM publications ORDER BY 1;
SELECT repository, generation, state FROM generations ORDER BY 1, 2;
SELECT pg_size_pretty(pg_database_size(current_database()));
SELECT count(*) FROM pg_stat_activity WHERE usename = 'freecg_reader';
```

After a crash of PostgreSQL the server connects again by itself.

## Roll back a bad publication

Give the repository, the bad generation and the good one:

```sh
freecg-server rollback shop 2 1
```

With PostgreSQL, as `freecg_writer` or the owner:

```sql
SELECT freecg_rollback_publication('shop', 2, 1);
```

- Clients that asked for generation 2 are rejected once, list again and get generation 1. With PostgreSQL and four busy clients the longest gap between answers was under 50 ms.
- The number 2 is spent, and so are lower ones. Publish the fix with `"expected": 1` and `"generation": 3`.
- The directory in `bodies` and the graph of generation 2 stay. The next publication removes that file, as it can never be shown again. PostgreSQL keeps its rows.

## Delete old generations

`freecg-ingest` does this after each publication. By hand:

```sh
freecg-server prune shop 3      # keep the visible one and the two before it
freecg-server delete shop 7     # or one by number
```

With PostgreSQL nothing is deleted by itself. As the owner of the tables:

```sql
SELECT freecg_prune('shop', 3);               -- keep the visible one and the two before it
SELECT freecg_delete_generation('shop', 7);   -- or one by number
```

- The visible generation is never deleted. You cannot roll back to a deleted one, so keep at least two.
- A deleted number is spent and cannot be published again.
- On Windows a file that the server still has open stays until the next deletion.
- PostgreSQL uses the freed space for the next generations. `VACUUM FULL` gives it back to the system and locks the tables meanwhile.
- Files in `bodies` stay. Nothing deletes them yet. A file that did not change is a hard link to the one of the previous generation and takes no more space.
- With PostgreSQL, rows that another generation still has stay. A deletion often frees little, because generations share most rows.
- Deleting the newest generation after a rollback reads whole tables. Other deletions only read what they delete.

## Back up and restore

```sh
freecg-server backup /srv/backup/2026-12-23
```

- It copies the store to a new directory while the server answers. Publications wait until it is done, for at most a minute.
- To restore, put that directory in the place of the store and start the server.
- `freecg-server check` finds a damaged file.

Back up the `bodies` directory, and the token, grant and source files. Copy `bodies` with a tool that keeps hard links, such as `tar` or `rsync -aH`, or the copy is much larger. 
### With PostgreSQL

Use the `pg_dump` of your PostgreSQL version.

```sh
pg_dump -U freecg_owner --format=custom --file freecg.dump freecg
```

To restore into a new cluster:

- Create the three roles and the empty database as [below](#postgresql). A dump does not hold roles, and without them the restore stops at the grants.
- Do not apply the migrations. They are in the dump.
- Restore, then refresh the statistics:

```sh
pg_restore -U freecg_owner --exit-on-error --dbname=freecg freecg.dump
psql -U freecg_owner -d freecg -c "ANALYZE nodes, edges, files"
```

- Put the files back and start the server.

The restored server gave the same answers to all 89 questions we compared, source included. Publishing went on from there. You can also publish everything again instead, since Git has the source.

## Upgrade

Back up first. With a store of files, replace the programs and start the server. The rest is for PostgreSQL.

 There is no way back from a migration except the backup.

1. Replace `freecg-server` and `freecg-ingest`, and start the server. New programs read the older schema.
2. Apply the migrations that are missing, one time each. `SELECT max(version) FROM schema_migrations` shows the last one.
3. Apply `reader.sql` and `writer.sql` again. Repeating them does no harm.
4. Publish. If the extractor changed, the first generation compares every file again and stores the rows that differ.

- Migration 5 builds new tables for all rows, with free disk space for a second copy of the database. With two generations of TypeORM (68,000 symbols and 247,000 links in 228 MB) it took 1.8 seconds, and wrote 179 MB of log. Queries go on meanwhile. At the end they wait for a moment, and a request that began before it can be rejected once. A publication waits up to 5 seconds and then fails. Run it again.
- Migration 5 keeps every published and rolled back generation with all its rows. Generations from before stay full copies until you [delete them](#delete-old-generations). One that was staged by hand and never published is dropped.
- Until migration 5 is there, new programs answer queries but refuse to publish.
- Migration 3 took under 0.1 seconds on a small graph with four clients connected, and none of them saw an error. It rebuilds indexes, so allow more time for a large database.
- Do not migrate first. The programs of 0.2.0-beta.1 reject every query on schema 3 or later.
- To return to old programs after the migration, restore the backup.
- Applying a migration twice fails and changes nothing.

| | Server 0.2.0-beta.1 | Newer server |
| --- | --- | --- |
| Schema 2 | works | answers queries, refuses to publish |
| Schema 3 or 4 | rejects queries | answers queries, refuses to publish |
| Schema 5 | rejects queries | works |
| Client 0.2.0-beta.1 | works | works |
| Newer client | works | works |

Fetched graphs have a smaller layout since 0.3.0-beta.1. Newer programs read those of 0.2.0-beta.1. After a return to 0.2.0-beta.1, run `freecg refresh` once while the server is reachable. Until then offline use says `offline: reader`.

0.2.0-beta.1 refuses to publish a repository with a file that it cannot parse. Newer versions publish what they can recover.

## PostgreSQL

| | Files (default) | PostgreSQL (option) |
| --- | --- | --- |
| Setup | nothing else to install | a database to run, back up and upgrade |
| Where the work runs | in the server, on its machine | in the database, which can use another disk, and takes the load of queries off the server |
| Disk | a whole graph for each generation | only what a commit changes |
| Generations | the newest ten | all, until you delete them |
| Access | who may read the directory | also roles: the server cannot write |
| Copies and failover | a copy of the directory | replication and recovery to a point in time |

Choose PostgreSQL to keep a long history, to separate the right to read from the right to write, or if you run and back up a database anyway. On one PC it was slower than files, see [Sizing](#sizing).

**On another machine** the database is only used with TLS, whatever `sslmode` says, and `sslmode=disable` is refused. The certificate has to be valid for `host` and come from an authority that the system trusts, or from one in the PEM file that `FREECG_DATABASE_CA` names. So `require`, `verify-ca` and `verify-full` all mean what `verify-full` means elsewhere. On the same machine TLS is off unless `sslmode` is one of these three.

The SQL files are in `sql` in the release archive, and in `rust/postgres/schema` and `rust/server` in this repository.

Create the roles and the database. `createuser` asks for each new password.

```sh
createuser -U postgres --pwprompt freecg_owner
createuser -U postgres --pwprompt --connection-limit=8 freecg_reader
createuser -U postgres --pwprompt freecg_writer
createdb -U postgres --owner freecg_owner freecg
```

Apply the migrations and the grants as the owner, in this order:

```sh
for f in sql/00?_*.sql sql/reader.sql sql/writer.sql; do
  psql -U freecg_owner -d freecg -v ON_ERROR_STOP=1 -f "$f" || break
done
```

Then set these in place of `FREECG_STORE`. A program refuses to start with both.

| Program | Variable | Value |
| --- | --- | --- |
| `freecg-server` | `FREECG_DATABASE` | `host=127.0.0.1 port=5432 user=freecg_reader dbname=freecg password=...` |
| `freecg-ingest` | `FREECG_WRITER_DATABASE` | the same with `freecg_writer` |

- `publish: Unsupported` means that the database lacks migration 5. See [Upgrade](#upgrade).
- A publication stores only the rows that differ from the newest generation in the database.

**Move from files to PostgreSQL.** With `FREECG_STORE` and `FREECG_WRITER_DATABASE` set, this publishes all generations with their numbers, without indexing again. The database must not have the repository yet.

```sh
freecg-server copy-to-postgres          # or one: copy-to-postgres shop
```

There is no way back except publishing again.

## Limits

- PostgreSQL keeps old generations until you delete them.
- No user accounts beyond the token file.
- No automatic fetch from Git and no CI hook.
- Several servers can share one store or database. Two were tested on one machine while new generations were published: both gave consistent answers, and a revoked token failed on both. A store of files has to be on a local disk of that machine.
- macOS and a Windows service were not tested.
- Everybody with a grant sees all of a repository.
