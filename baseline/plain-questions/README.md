# Questions in the words of other people

302 questions about 24 public repositories, taken from the issues that people
opened there. Each question names the source files that the fix changed. It is
for the ranking of `freecg_explore`. The author of the ranking wrote the
questions of [explore-eval](../explore-eval/README.md), and those are used up.

## How it was collected

`collect.py` asks GitHub for merged pull requests that close exactly one issue
and change 1 to 4 source files and at most 200 lines of them. Tests, docs and
generated files do not count. It drops an issue whose text names a changed file.

- The question is the title of the issue, sometimes with one or two sentences of
  its text or without a tag or version. The script checks that no word was added.
- `expected` is the changed files. Each repository has one pinned commit, the
  parent of its oldest candidate fix. The script checks that every later fix
  comes after it, that the changed code is there and that the fix is not.
- An agent (Claude) read each question with the start of the issue and of the
  diff, both cut (the diff to 900 to 1,500 characters). It dropped vague questions, fixes in
  another place than described, new rules or quests that only touch a registry,
  and changes to doc comments only, unless the issue is about those.
- `choices.txt` has the choice. The class is `plain` (no name from the code, no
  command or option), `mixed` (one or two) or `names` (mostly names).

The split was made with a hash of the repository names, one of each language,
before any run. **freeCG was never run on the held-out half.** micrometer took
the place of mockito there, which had too few usable fixes.

| Language | tuning | held-out |
| --- | --- | --- |
| TypeScript | vite 14 | excalidraw 14 |
| Python | scrapy 12 | sphinx 13 |
| Java | junit-framework 10 | micrometer 11 |
| Go | cli 10 | hugo 13 |
| Rust | nushell 11 | helix 14 |
| C | valkey 13 | neovim 14 |
| C++ | prismlauncher 13 | keepassxc 13 |
| C# | jellyfin 16 | nunit 11 |
| Ruby | mastodon 13 | fastlane 14 |
| PHP | phpmyadmin 14 | composer 14 |
| Kotlin | streetcomplete 11 | detekt 10 |
| Swift, Scala | swift-package-manager 14 | metals 10 |
| plain, mixed, names | 100, 49, 2 | 82, 65, 4 |

## Known weaknesses

- A fix is not the only right answer. Other files can explain the problem too.
  Some fixes also touch a header or a caller that the question does not mention.
- The halves differ: 66% of the tuning half is plain, 54% of the other. Compare
  by class. fastlane and neovim are almost all `mixed`.
- mastodon and phpmyadmin have many fixes in TypeScript, neovim some in Lua.
- The issues are recent, and some were written with an AI tool.
- One agent chose the questions and the classes. Nobody checked them again.

## Run it

```sh
python baseline/explore-eval/run.py CLONES WORK --questions baseline/plain-questions \
    --split tuning --native NAME=FREECG_EXE [--show] [--out FILE]
```

freeCG 1.2.2 on the tuning half, one run (`results-tuning.json`). The columns are
explained in explore-eval.

| Class | n | recall | first | share |
| --- | --- | --- | --- | --- |
| all | 151 | 0.469 | 0.318 | 0.193 |
| plain | 100 | 0.467 | 0.310 | 0.193 |
| mixed | 49 | 0.452 | 0.327 | 0.189 |
| names | 2 | 1.000 | 0.500 | 0.291 |

67 of the 151 questions show no expected file at all. mastodon (0.192) and
jellyfin (0.250) have the lowest recall, phpmyadmin (0.786) the highest.
