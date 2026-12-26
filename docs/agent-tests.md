# Claude, Codex and Mistral Vibe with freeCG

Does an agent answer the same question with less when it has freeCG? That depends on the agent.

**This comparison is not finished.** Only Claude had the full test, with freeCG 1.0. Codex and Vibe had small trials with 2.2.0. All of them will get the same questions with version 3.0, and this page will then have one table.

| Agent and model, low effort | freeCG | Questions × runs | Tokens | Time | Tool calls | In short |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| Claude Code, Opus 5.6 | 1.0 | 7 × 4 | **-21%** | **-28%** | **-68%** | Saves, and costs 40% less |
| Mistral Vibe, Mistral 5 Flash | 2.2.0 | 4 × 3 | **-49%** | **-48%** | **-29%** | Saves, but needs a [rule](agents.md#how-the-agent-should-use-it) |
| Codex, GPT-6.2 Sol | 2.2.0 | 4 × 2 | -8% | -4% | **-43%** | Fewer calls, no real saving |

Do not compare the rows with each other. The questions, the versions of freeCG and the number of runs differ. For Claude the changes are averaged per project, for the other two they come from the means below.

## Codex and Vibe

Four questions about raft and scrapy: how something works, what a change needs, and where a bug is. Mean per question:

| | Runs | Tokens | Tool calls | Seconds | Expected parts named |
| --- | ---: | ---: | ---: | ---: | ---: |
| Mistral 5 Flash, no freeCG | 12 | 289,617 | 9.6 | 43.8 | 60% |
| Mistral 5 Flash, freeCG 2.1.0 | 12 | 272,271 | 12.4 | 38.3 | 56% |
| Mistral 5 Flash, freeCG 2.2.0 | 12 | **147,452** | **6.8** | **22.6** | **75%** |
| GPT-6.2 Sol, no freeCG | 8 | 88,091 | 4.9 | 27.8 | 55% |
| GPT-6.2 Sol, freeCG 2.2.0 | 8 | 81,142 | 2.8 | 26.6 | 60% |

- **Vibe** cuts tool answers over 4,000 tokens, so the model lost most of the code. Since 2.2.0 it gets shorter answers that arrive whole.
- **Codex Sol** used fewer tokens in all only because of one question. On the other three it used more, and tokens that were not cached rose by 56%.
- **Codex Astra** was tried once per question and used 63% more tokens with freeCG. One run is too few to rely on.
- freeCG was changed with the help of these four questions, so other questions can give worse results.

## Claude

Seven questions about seven projects that were not used for tuning, four runs each. The average question cost $0.24 instead of $0.40, and the answers named 87.5% of the expected parts with and without freeCG. [Every project, other tools and the limits](release-candidate.md#agent-benchmark).

## What this does not show

- **High effort** was not tested with any agent.
- **Expected parts** are names that a good answer should mention. They show whether an answer is complete, not whether each statement is right.
- Tokens are all text that the model reads and writes, including text it reads again from its cache.

The [script](../baseline/agent-bench/run.py) asks all three agents and hides your own rules and settings from them.
