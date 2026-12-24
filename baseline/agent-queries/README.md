# Queries of agents

Nine `freecg_explore` queries with which agents that worked on this repository did not get what
they needed, in their own words, except `agent-callers`, which is close to it. They were logged
with 1.2.2 on 2026-12-24. `expected` are the files that they had to find in another way.

```sh
python baseline/explore-eval/run.py CLONES WORK --questions baseline/agent-queries \
    --native NAME=FREECG_EXE --show
```

| | n | recall | first | share | size |
| --- | --- | --- | --- | --- | --- |
| 1.2.2 | 9 | 0.556 | 0.556 | 0.273 | 21156 |
| 2.0.0 | 9 | 0.648 | 0.556 | 0.259 | 19295 |
| 2.0.0, `baseline/` set aside | 9 | 0.648 | 0.556 | 0.258 | 19574 |

With the last row's `freecg.json`, now in this repository, a file of `expected` or `also` comes
first in 78% of the answers, before 67%, and such files fill 42% of them, before 35%.

- All nine are failures, so the figures say nothing about how often `explore` fails.
- The set is small, from one repository and for tuning only. A change has to help on questions
  that nobody has looked at as well.
- Not all problems are visible in these figures. Three queries name a file and get it, but also
  namesakes in files of other languages. `share` shows that in part.
