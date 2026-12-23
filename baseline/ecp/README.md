# Compared with Egent Code Plexus

[Egent Code Plexus](https://github.com/coseto6125/egent-code-plexus) 0.18.1 (`ecp`) against the 1.1 branch of freeCG before its version change, on the projects and with the judges of [the accuracy test](../accuracy/README.md). Measured on 23 December 2026.

`ecp` stores no line for a link, only the symbol that uses something. So both graphs were scored without lines: a link counts if the use is anywhere in that symbol. **This is easier than the rule in the accuracy test, and the figures cannot be compared with those there.**

| Language (projects) | freeCG correct | ecp correct | ecp correct, any overload accepted | freeCG found | ecp found |
| --- | ---: | ---: | ---: | ---: | ---: |
| Java (9) | 99.4% | 89.2% | 96.4% | 98.8% | 57.1% |
| Kotlin (5) | 100.0% | 78.4% | 81.8% | 97.6% | 65.5% |
| C (4) | 99.9% | 90.5% | 93.7% | 96.2% | 71.2% |
| C++ (6) | 99.9% | 86.4% | 95.4% | 97.5% | 41.5% |
| PHP (5) | 99.5% | 97.8% | 97.9% | 99.7% | 87.5% |
| Ruby (5) | 99.9% | 85.7% | 86.5% | 96.4% | 48.1% |
| Go (12) | 100.0% | 90.6% | 90.7% | 96.3% | 64.0% |
| Python (12) | 98.9% | 92.2% | 92.4% | 99.2% | 74.3% |
| C# (9) | 99.7% | 88.9% | 92.0% | 97.9% | 56.7% |
| Dart (6) | 99.6% | 86.5% | 86.6% | 98.8% | 50.9% |
| Swift (6) | 99.9% | 87.5% | 89.5% | 94.3% | 51.1% |
| Rust (38) | 99.3% | 87.3% | 87.8% | 90.7% | 64.4% |
| TypeScript (4) | 99.8% | 95.6% | 95.8% | 97.6% | 68.3% |

- Scala and Objective-C are left out, as `ecp` does not list them as supported.
- "Found" counts links to calls, types and files. Links that `ecp` calls heuristic are left out.
- The projects are those that freeCG was developed with and judged on. For `ecp` they are new.
- **Time for a first index:** a median of 0.65 s for freeCG and 0.76 s for `ecp`, one run each on a busy PC. `ecp` was faster in 49 of 128 projects, among them TypeORM with 1.5 s against 2.7 s. It took over two minutes for this repository.
- **VS Code on a quiet PC** (21,743 files, medians of three alternating rounds, freeCG 1.1): `ecp` is faster and smaller. It took 19.7 s, 2.3 GB of memory and 0.47 GB of disk, freeCG 26.6 s, 2.6 GB and 1.09 GB. `ecp` skipped 9 files over 1 MB. Its own page gives 8.6 s on other hardware.

To repeat it for one project, run in this order: `ecp admin index --repo REPO`, `freecg index --repo REPO --cache CACHE`, then

```sh
python baseline/ecp/todb.py ECP REPO ecp.sqlite CACHE/.../baseline.sqlite freecg.sqlite
python baseline/accuracy/score.py LANGUAGE REPO ROWS.jsonl ecp=ecp.sqlite freecg=freecg.sqlite
```
