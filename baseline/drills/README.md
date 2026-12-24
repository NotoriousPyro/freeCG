# Operator drills

Scripts that install, upgrade, damage, back up, restore and roll back freeCG, and check the outcome of each step. The guides for [local use](../../docs/upgrading.md) and the [team server](../../docs/team-server.md) state what they showed.

| Script | Drills | Results |
| --- | --- | --- |
| `local.py` | 1 clean install, 2 upgrade, 3 rollback, 4 backup, damage and kill, 5 migration | `local-windows.json`, `local-linux.json` |
| `team.py` | 6 deployment, 7 schema upgrade, 8 backup and restore, 9 bad publication and revocation | `team.json` |
| `store.py` | A server from files: deployment, rollback, backup, damage, killed publishers. With `--pg` the same answers, speed and size as with PostgreSQL | `store.json` |
| `servers.py` | 8, 32 and 64 clients with and without TLS, and two servers on one store. With `--drills postgres --pg` also on PostgreSQL that is reached with TLS. Needs `load`, an example of `rust/server` | `servers.json` |
| `load.py` | 10 load on 2 CPUs and 4 GB, Linux only | `load.json` |
| `commits.py` | Time and space of commits of one file, not a pass or fail | Printed |
| `plugin.py` | Marketplace and plugin in private homes | `plugin.json` |

- Drills that start from SpannerCG or an older freeCG use the sources of the commit in `common.py`, which still has the TypeScript files.
- Each needs Python 3.11 or later and about one to two minutes. The top of each script explains its arguments.
- Each empties its `--work` directory, uses private home directories and stops what it started.
- The team drills need the programs of PostgreSQL 17 with `pg_dump` and `psql`. They were unpacked from the Debian packages of postgresql.org with `dpkg -x`, without an installation.
- `load.json` comes from an idle machine, with `--label quiet --seconds 60`. The other times come from a busy one and are trial numbers.
- `load.py` holds PostgreSQL, server and publisher in one systemd slice with `MemoryMax=4G`, no swap and `CPUQuota=200%`, and pins them to two CPUs. It reads the limits back from the kernel. The CPUs are not reserved, so other work can still slow them. The clients run outside.
