# Compared with CodeGraphContext

[CodeGraphContext](https://github.com/CodeGraphContext/CodeGraphContext) 0.6.15 (`cgc`) with its default settings, on the projects, with the judges and by the rule of [the accuracy test](../accuracy/README.md). Measured on 23 December 2026. The figures of freeCG are from that test.

| Language (projects) | freeCG correct | cgc correct | cgc correct, any overload accepted | freeCG found | cgc found | cgc found, calls only |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Java (9) | 100.0% | 73.7% | 97.8% | 98.6% | 44.2% | 66.7% |
| Kotlin (5) | 100.0% | 93.2% | 97.9% | 97.0% | 46.4% | 53.7% |
| Scala (5) | 99.7% | 81.4% | 87.6% | 96.0% | 17.5% | 28.0% |
| C (4) | 100.0% | 98.4% | 98.6% | 95.4% | 60.6% | 95.5% |
| C++ (6) | 99.9% | 84.6% | 93.9% | 98.1% | 12.3% | 16.2% |
| PHP (5) | 99.9% | 93.7% | 98.5% | 99.5% | 52.0% | 77.7% |
| Ruby (5) | 99.9% | 86.9% | 94.2% | 96.2% | 34.4% | 43.1% |
| Go (12) | 100.0% | 93.1% | 95.0% | 97.5% | 23.2% | 36.4% |
| Python (12) | 100.0% | 75.7% | 79.8% | 99.3% | 41.8% | 41.9% |
| C# (9) | 99.8% | 80.8% | 94.0% | 97.8% | 9.3% | 20.3% |
| Dart (6) | 99.9% | 80.2% | 82.9% | 98.3% | 30.4% | 35.6% |
| Swift (6) | 99.7% | 92.0% | 99.0% | 95.0% | 22.1% | 41.3% |
| Rust (38) | 99.6% | 77.8% | 89.0% | 95.1% | 22.5% | 41.5% |
| TypeScript (3) | 100.0% | 68.8% | 80.3% | 98.0% | 28.7% | 49.4% |

- One TypeScript project, this repository, did not finish in 15 minutes and is left out for `cgc`.
- Objective-C is left out, as `cgc` does not support it.
- "Found" counts links to calls, types and files. `cgc` keeps calls and base classes. Its imports lead to a name and not to a file, so they do not count. The last column shows calls alone.
- Links that `cgc` calls heuristic are left out.
- `cgc` can also use separate SCIP indexers for some languages. That is off by default and was not tested. It may do better.
- The projects are those that freeCG was developed with and judged on. For `cgc` they are new.
- **Time for a first index:** a median of 10 s for `cgc` on a busy PC at low priority. freeCG took 0.65 s in [another run on that day](../ecp/README.md).

To repeat it for one project, run `cgc index REPO`, then with the Python that has CodeGraphContext

```sh
python baseline/codegraphcontext/todb.py REPO cgc.sqlite
python baseline/accuracy/score.py LANGUAGE REPO ROWS.jsonl cgc=cgc.sqlite
```
