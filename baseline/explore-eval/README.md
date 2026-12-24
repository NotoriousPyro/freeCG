# Does `freecg_explore` show the right files?

98 questions about 9 repositories in 6 languages, each pinned to a commit. Each
question names the files that a developer must read (`expected`) and files that
also help (`also`). They were chosen by reading the
code, not from the output of a tool. The author of the ranking also wrote the
questions, so treat small differences with care.

| Split | Repositories |
| --- | --- |
| tuning | freecg (Rust, TypeScript, Python), bbolt (Go), flask (Python), hono (TypeScript) |
| held-out | ripgrep (Rust), gson (Java), httpx (Python), caddy (Go), sidekiq (Ruby) |

The held-out questions were written before any change to the ranking. They were
run once before it (`results-before.json`) and first run again when the ranking
was final. Later runs, such as `results-after.json`, gave the same files. Do not tune on them. A new round of tuning needs new
held-out repositories, since the results of these are known now.

```sh
python baseline/explore-eval/run.py CLONES WORK --native old=OLD_EXE --native new=NEW_EXE \
    [--reference OLD/dist/bin/codegraph.js] [--split tuning] [--repeat 4] [--show] [--out FILE]
```

OLD is a checkout of commit [bddd941](https://github.com/getfreecg/freeCG/tree/bddd9414d7b93a1f719efb6af4b762c0bcd5d1ca), the last one with the TypeScript tool,
after `npm ci` and `npm run build`.

Measures: `recall` is the share of the expected files whose source is shown,
`first` tells whether the first file is an expected one, and `share` is the part
of all returned characters in expected files. `+rel` also accepts the files
under `also`. The size is in characters, the times are in milliseconds.

`--calls baseline/agent-sessions/a.json` replays captured agent calls instead
and lists the files that one build shows and another does not.

## Results

See the two result files for every question. Old is commit 87aff42, the
reference is the TypeScript tool.

| | recall | first | share | size |
| --- | --- | --- | --- | --- |
| tuning, old | 0.589 | 0.426 | 0.279 | 18018 |
| tuning, new | 0.759 | 0.681 | 0.421 | 16050 |
| tuning, reference | 0.589 | 0.447 | 0.267 | 18230 |
| held-out, old | 0.611 | 0.451 | 0.257 | 17564 |
| held-out, new | 0.859 | 0.765 | 0.482 | 12724 |
| held-out, reference | 0.601 | 0.471 | 0.266 | 17155 |

Six questions lost recall: caddy-03, caddy-08, ripgrep-01, sidekiq-07,
freecg-15 and hono-02. The reference is better on the same six.

The freecg commit must be reachable from its remote, or clone it by hand from a
local checkout.

Known misses: words with no counterpart in a name, comment or path, such as
"what happens when a file changes while an agent is asking". Only paths, names
and doc comments are read, not the text of the files.
