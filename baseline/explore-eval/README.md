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

OLD is a checkout of commit [81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c), the last one with the TypeScript tool,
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

## With the words of the whole text

`results-words.json`, 1.2.2 against commit 5593cc0, whose ranking was tuned on
[plain-questions](../plain-questions/README.md). `cut` is the recall in as much text as the
answer of the first server.

| | recall | cut | first | share | size |
| --- | --- | --- | --- | --- | --- |
| tuning, 1.2.2 | 0.759 | 0.759 | 0.660 | 0.427 | 15578 |
| tuning, new | 0.879 | 0.869 | 0.617 | 0.378 | 13589 |
| held-out, 1.2.2 | 0.859 | 0.859 | 0.745 | 0.488 | 12947 |
| held-out, new | 0.879 | 0.859 | 0.745 | 0.475 | 11261 |

Worse: the first file on the tuning half, and the share on both. Over all 98 questions `cut` is
10 up and 2 down, first file 5 up and 7 down. Of the 22 recorded agent calls, 8 no longer show
one to three files that they showed before.
