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
before any run. The held-out half was first run when the ranking below was final.
It is used up now: do not tune on it. micrometer took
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

## The fresh set

120 more questions (`"split": "fresh"`) from twelve other repositories, one for each
language: actual, beets, jabref, lazygit, typst, radare2, mixxx, duplicati,
openfoodnetwork, librenms, Anki-Android and scala-steward. Collected with the same
script on 2026-12-24. The first 10 usable fixes of each, in the order of their merge.
Left out as unclear: 10 of those looked at (two of tests, two of build files or
upgrades, the others vague). Matomo, BookStack, GLPI and Kimai had too few usable fixes.

freeCG was not run on it before the ranking was final. The agent that chose the
questions saw parts of the ranking code by mistake after the repositories were listed
and before the questions were chosen. The choice followed the order of the merges.

Scored once on 2026-12-24, with the ranking of "More files with less room" below. It is
used up now.

## The third held-out set

120 more questions (`"split": "held-out-3"`) from twelve other repositories, for the ranking of
3.0. Collected on 2026-12-24 with the same script and rules. **Not used yet.** No version of
freeCG was run on it.

| Language | repository | plain | mixed | names |
| --- | --- | --- | --- | --- |
| TypeScript | withastro/astro | 2 | 8 | 0 |
| Python | pylint-dev/pylint | 1 | 8 | 1 |
| Java | keycloak/keycloak | 8 | 1 | 1 |
| Go | go-gitea/gitea | 9 | 1 | 0 |
| Rust | astral-sh/uv | 1 | 9 | 0 |
| C | mpv-player/mpv | 7 | 3 | 0 |
| C++ | qbittorrent/qBittorrent | 9 | 1 | 0 |
| C# | PowerShell/PowerShell | 2 | 6 | 2 |
| Ruby | rubocop/rubocop | 3 | 7 | 0 |
| PHP | nextcloud/server (`server.json`) | 8 | 2 | 0 |
| Kotlin | thunderbird/thunderbird-android | 10 | 0 | 0 |
| Swift | realm/SwiftLint | 0 | 10 | 0 |
| all | | 60 | 56 | 4 |

The first 10 usable fixes of each, in the order of their merge. The choices are in
`choices-3.txt`. `patches` got the 24 latest fixes of each repository, but 17 for uv: with 24 only
11 were left, because uv had moved its crates. It dropped 35 of these 281, because the code at the
pinned commit was missing, too different or already fixed.

Going through the rest in order, 126 fixes gave the 120. These 6 were left out:

- The fix is in another place than described, or only changes a help text: mpv 18475 and 18582,
  nextcloud 66110.
- The changed files only list or call a new file: gitea 40603, nextcloud 66686.
- Only build files: thunderbird-android 11843.

ktorio/ktor had too few usable fixes (15), so thunderbird-android took its place.

To know when reading results:

- Compare by class. uv, SwiftLint, astro and pylint are mostly `mixed`, others mostly `plain`.
- 5 expected files of SwiftLint are `*RuleExamples.swift`. They hold the examples of a rule.
- Some fixes are in another language than the repository: Lua, Swift and C++ in mpv, JavaScript
  in qBittorrent, TypeScript in gitea, Java in thunderbird-android.
- The agent (Claude) that chose did not read the ranking code or the result files. It did read
  this README, with the results and the description of the ranking.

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

## Results

"New" ranks files with the words of their whole text, prefers symbols whose text has
the words of the question, and gives more files less room each. `cut` is the recall in as much
text as the answer of 1.2.2. All rows are in `results-tuning.json` and `results-held-out.json`,
made with `--native 1.2.2=EXE --native new=EXE` and commit 5593cc0.

| | n | recall | cut | first | share | size |
| --- | --- | --- | --- | --- | --- | --- |
| tuning, 1.2.2 | 151 | 0.469 | 0.469 | 0.318 | 0.193 | 19984 |
| tuning, new | 151 | 0.631 | 0.624 | 0.371 | 0.211 | 20521 |
| **held-out, 1.2.2** | 151 | 0.472 | 0.472 | 0.265 | 0.172 | 19642 |
| **held-out, new** | 151 | 0.624 | 0.624 | 0.377 | 0.200 | 19198 |
| held-out plain, 1.2.2 | 82 | 0.354 | 0.354 | 0.159 | 0.120 | 19676 |
| held-out plain, new | 82 | 0.546 | 0.546 | 0.244 | 0.149 | 19484 |
| held-out mixed, 1.2.2 | 65 | 0.588 | 0.588 | 0.385 | 0.232 | 19490 |
| held-out mixed, new | 65 | 0.699 | 0.699 | 0.523 | 0.256 | 18844 |
| held-out names, 1.2.2 | 4 | 1.000 | 1.000 | 0.500 | 0.273 | 21403 |
| held-out names, new | 4 | 1.000 | 1.000 | 0.750 | 0.336 | 19075 |

Held-out, paired: `cut` 36 questions up and 4 down, first file 21 up and 4 down (sign flips,
p below 0.001 for both). For plain questions alone the first file is 9 up and 2 down (p 0.06).
47 of the 151 still show no expected file, before 71.

Why the tuning half missed files before (221 expected files, 93 shown): no entry point in the file 56,
dropped by a filter 24, no word in common 20, below the score floor 15, no room 12, other 1.
Variants on the tuning half, against the build before (`cut` 0.462, first 0.318):

| | cut | first | share |
| --- | --- | --- | --- |
| words of the text, weight 0.3 | 0.500 | 0.331 | 0.205 |
| words of the text, weight 1 | 0.562 | 0.318 | 0.213 |
| words of the text, weight 2 | 0.584 | 0.351 | 0.227 |
| words of the text, weight 3 | 0.571 | 0.331 | 0.213 |
| weight 2, and words inside of symbols | 0.583 | 0.377 | 0.229 |
| the same, and less room for each file (taken) | 0.627 | 0.377 | 0.212 |
| the same with an entry point for the best 3 files | 0.632 | 0.371 | 0.209 |
| the same with the best passage of 30 lines | 0.625 | 0.384 | 0.215 |

Choosing among 22 variants on eleven repositories and scoring the twelfth gives `cut` 0.610 and
first 0.364. Rarer words counting more, more entry points and a lower floor did not help.

A model on top, not built: `jina-code` of the study on branch `t3/model-study`,
with weight 0.25 gives `cut` 0.648 on the tuning half (6 up, 2 down, p 0.11) and the same first
file. It took 16 minutes to read the 167,321 symbols of the twelve projects.

## More files with less room

The next version looks at the 12 files with the best words, also if no entry point is in them.
It shows up to twice as many files. The first one gets 1.25 times the usual room for a file,
before 1.5, the next two a fifth, before 0.35, and all others a tenth, but at least 700
characters. A query with three names or more is only answered as a list of names if it has at
most two plain words for each name.

Before is commit 444f111 without this.

| | n | recall | cut | first | share | size | no expected file |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **fresh, before** | 120 | 0.546 | 0.546 | 0.325 | 0.184 | 17321 | 42 |
| **fresh, new** | 120 | 0.663 | 0.663 | 0.325 | 0.170 | 16891 | 28 |
| tuning, before | 151 | 0.631 | 0.631 | 0.371 | 0.211 | 20535 | 44 |
| tuning, new | 151 | 0.714 | 0.714 | 0.377 | 0.198 | 19280 | 30 |
| old held-out, before | 151 | 0.624 | 0.624 | 0.377 | 0.200 | 19209 | 47 |
| old held-out, new | 151 | 0.693 | 0.693 | 0.377 | 0.187 | 18063 | 37 |
| explore-eval, before | 98 | 0.879 | 0.879 | 0.684 | 0.428 | 12391 | 5 |
| explore-eval, new | 98 | 0.918 | 0.908 | 0.684 | 0.404 | 11209 | 4 |

Fresh, paired: 20 questions up and none down (sign flips, p below 0.001). The first file is the
same for all 120. The variant was chosen among 35 on the other three sets, so only the fresh
rows are a fair test. They are in `results-fresh.json`, made with `run.py` as above and
`--split fresh --native before=EXE --native new=EXE`. The other rows come from a script of the
study with the same measures.

Worse: less text of each file, so an agent may have to ask again for the rest of one. `share`
falls by 1 to 2 points. This was not tested with agents. The answers to 22 recorded agent calls
took 36.7 ms instead of 35.5 ms (medians).

## Where to look next

Work for 3.0. An answer to a question now ends with the names of up to 20 more files, those whose
words fit best after the files shown, with three symbols each. Before it listed up to 10 files
that the links had led to, and only in projects of 500 files or more. The list takes only room
that is left, so it removes no source. A word such as "doesn't" is no longer cut into "doesn",
which counted as a rare word.

`named` counts the expected files that are shown or in the list.

| | n | recall | first | named | size |
| --- | --- | --- | --- | --- | --- |
| tuning, 2.0.0 | 151 | 0.714 | 0.377 | 0.766 | 19280 |
| tuning, new | 151 | 0.714 | 0.377 | 0.846 | 20500 |
| old held-out, 2.0.0 | 151 | 0.693 | 0.377 | 0.720 | 18063 |
| old held-out, new | 151 | 0.696 | 0.377 | 0.843 | 19378 |
| explore-eval, 2.0.0 | 98 | 0.918 | 0.684 | 0.918 | 11209 |
| explore-eval, new | 98 | 0.918 | 0.684 | 0.985 | 12575 |

The length and lower limit of the list were chosen on these three sets, so none of them is a fair
test. The third held-out set was not run. Worse: answers are 6 to 12% longer, `share` falls by
about 1 point, and junit-framework goes from 1.000 to 0.950 `named`, because links had
led the old list to one file whose words are not among the next 20. On the nine queries of [agent-queries](../agent-queries/README.md)
`named` goes from 0.685 to 0.815 and the median time from 61 to 66 ms, on a PC in use. The words
alone changed one question of the 400. Not tested: whether agents use the list.

Tried and not taken: a lift for files that define a symbol whose name two words of the question
make up, such as `node_id` for "node id". Without it, recall and first are 0.714 and 0.377
(tuning), 0.696 and 0.377 (old held-out), 0.918 and 0.684 (explore-eval).

| lift | tuning | old held-out | explore-eval |
| --- | --- | --- | --- |
| 0.2 | 0.721, 0.371 | 0.696, 0.377 | 0.918, 0.673 |
| 0.35 | 0.712, 0.371 | 0.696, 0.371 | 0.913, 0.673 |
| 0.5 | 0.706, 0.371 | 0.696, 0.371 | 0.913, 0.663 |

Faster: a question no longer searches the names of all symbols for its words, and for names that
contain them. These two searches are older than the ranking by the words of files. Medians of one
run each on a PC in use, three repositories at a time:

| | named before | named now | ms before | ms now |
| --- | --- | --- | --- | --- |
| tuning | 0.846 | 0.843 | 69 | 42 |
| old held-out | 0.843 | 0.853 | 60 | 38 |
| explore-eval | 0.985 | 0.985 | 19 | 16 |
| agent-queries | 0.815 | 0.815 | 64 | 44 |

`recall` and `first` stay the same, but for `recall` of tuning, 0.714 to 0.715.

Not solved: the question of [#61](https://github.com/getfreecg/freeCG/issues/61) now shows
`layout.rs` and `nodes.rs`, but still not `node_id`. Six functions of this repository have that
name, and a pair with more than four matches is ignored.

## What earlier commits say

People describe a problem in other words than the code, but often in those of an earlier commit.
freeCG now reads the messages of the last 4,000 commits and the files that each changed. The files
of the 50 commits that fit a question best get up to 0.35 on top, where the best file by its words
has 1. Merges and commits of more than 20 files do not count. The history of each clone was fetched
up to its pinned commit, which is older than every fix that the questions come from.

| | n | recall | first | named | share | size | no expected file |
| --- | --- | --- | --- | --- | --- | --- | --- |
| tuning, 2.0.3 | 151 | 0.715 | 0.377 | 0.843 | 0.184 | 20549 | 30 |
| tuning, new | 151 | 0.747 | 0.444 | 0.844 | 0.216 | 20010 | 26 |
| old held-out, 2.0.3 | 151 | 0.696 | 0.377 | 0.853 | 0.167 | 19391 | 36 |
| old held-out, new | 151 | 0.732 | 0.411 | 0.869 | 0.189 | 18632 | 30 |
| fresh, 2.0.3 | 120 | 0.672 | 0.325 | 0.808 | 0.153 | 18263 | 27 |
| fresh, new | 120 | 0.730 | 0.367 | 0.831 | 0.175 | 18040 | 22 |
| explore-eval, 2.0.3 | 98 | 0.918 | 0.684 | 0.985 | 0.357 | 12622 | |
| explore-eval, new | 98 | 0.900 | 0.704 | 0.985 | 0.374 | 12241 | |

Weight and cut-offs were chosen on the tuning half alone, among ten variants. A first trial outside of
freeCG had shown a gain on the old held-out half too. Paired, by sign flips: recall of old held-out 11
questions up and 3 down (p 0.05), fresh 10 up and 2 down (p 0.03). The first file there is 10 up and
5 down, and 9 up and 4 down, which can be chance (p 0.3 each). The third held-out set was not run.

Worse: on `explore-eval` three questions show an expected file less, and none shows more.

It needs the history. A clone made with `--depth 1` gets the same answers as before, and so does a
team server. Each question is in `results-history.json`, made with `run.py` as above.

Tried after that and not taken: a lower limit for the files that are shown, 0.38 instead of 0.45 of the
best score. It never lost an expected file, but gained few outside of the tuning half for the room.

| | recall | questions up | size |
| --- | --- | --- | --- |
| tuning | 0.747 to 0.776 | 7 | +6% |
| old held-out | 0.732 to 0.740 | 3 | +7% |
| fresh | 0.730 to 0.745 | 3 | +7% |
| explore-eval | 0.900 to 0.908 | 2 | +7% |
