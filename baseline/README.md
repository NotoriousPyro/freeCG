# Goal 01 - TypeScript reference

Windows PowerShell, from this worktree. Use a real Node binary first on PATH.
The NVM proxy requested missing Node 24. This run used supported Node 26.14.0,
npm 11.21.3, TypeScript 5.9.3 and Python 3.13.4. No native prebuild.
The reference commit is b4f30132ff1c80596efc96154861bfd3c344b17d.
Use that revision of src, package.json, package-lock.json and tsconfig.json.
Build before every replay. The script checks those tracked inputs against Git.

```powershell
npm.cmd ci --no-audit --no-fund
npm.cmd run build
python -m pip install --target node_modules/.baseline psutil==7.2.2
node -e "const k=require('./dist/extraction/kernel'); console.log(['typescript','luau'].map(l=>[l,k.kernelRoutes(l)]),require('typescript').version)"
python baseline/replay.py baseline/run-new
python baseline/verify.py baseline/run-new
python baseline/verify.py baseline/evidence
```

Choose a new output path each time. Both kernelRoutes probes returned false
(WASM fallback). The harness passes a minimal environment, isolated home,
temp, config and Git repos, with daemon and watcher disabled. No setup,
credentials, Omni or shared instance. src/bin/codegraph.ts indexPreflight
allows local persistence. Ephemeral writes and --repo need remote configuration.
src/index.ts imports Spanner code even locally but selects the local database
without an attachment. The npm SDK remains a build dependency.

Seed 41 steps through 100 nodes in each of 50 cycles, with one hub and
one isolated function per file. Seven additional files cover Unicode,
overloads, two call sites, Luau require, add/delete/rename and shifting a
definition without rewriting the caller. Compare each sync to a clean rebuild.
Normalized JSON preserves sorted row multisets, opaque node IDs, metadata,
unresolved references and file hashes. Only timestamps and generated edge
and reference row numbers are dropped. The uncompressed SHA256 names each
distinct export. Local .db backups for Rust tests are ignored and reproducible.

## Findings

Both runs agree before and after editing. All 30 processes exited successfully.
No confirmed upstream failure on these inputs. Two TS call sites survive,
but callers presents one function plus the importing file. Three overload
declarations including the implementation yield one echo node. Default MCP
discovery advertises only spannercg_explore (src/mcp/tools.ts getTools).
Direct spannercg_search succeeds despite being unlisted. An initial verifier
expected it to be listed and was corrected after source inspection.

evidence/raw.json contains arguments, stdout, stderr, timings and memory in
bytes. evidence/report.json records the machine, graph sizes and wall times
in ms, median, nearest-rank p95, range and serial operations per second.
CLI starts a new process each time. Startup uses version. MCP times include
initialize, list, first search and 20 warm searches per session in that order.
OS page cache uncontrolled. No cold-cache, concurrent or Spanner claims.
Two builds cannot estimate a population tail. Sampling approximately every
10 ms includes descendants, may miss short peaks and double counts shared
RSS. SQLite config requests a 256 MiB mmap ceiling. Actual mapped bytes
were not measured. export_mmap_limit belongs to Python's separate connection.
No standalone import or snapshot step exists on this reference path.

## Automated replay

The freeCG workflow verifies the archived graphs, rebuilds the pinned
TypeScript inputs and runs both replays on Windows. Temporary parent paths
in command arguments and output are replaced with `<fixture>`. Timings
are diagnostic. Shared runner latency is never a pass threshold.

## Large projects

`python baseline/large_project.py` makes a project of any size from invented Lean or TypeScript code, measures the time, peak memory and disk use of its index, also by phase, and compares two indexes row by row. Its first lines say how.
