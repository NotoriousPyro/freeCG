# Contributing to freeCG

Open pull requests against `main` in [getfreecg/freeCG](https://github.com/getfreecg/freeCG).
Keep changes focused and describe how you tested them. All submissions
go through pull request review.

For graph changes, include the source fixture, expected nodes or edges
and the result after an edit and a clean rebuild. Explain any deliberate
difference from the [saved answers of SpannerCG](baseline/saved/README.md). For performance changes,
include the workload, versions, machine, repeated measurements and
memory use. See [the baseline](baseline/README.md) for replay instructions.

The [website](https://getfreecg.github.io/) is built from the Markdown
files and the tables of README.md. Edit those, then look at the result with
`npm ci --prefix site` and `node site/build.mjs`, which write `site/out` and
report dead links. [Its own repository](https://github.com/getfreecg/getfreecg.github.io)
publishes main every hour.

freeCG is independently maintained. Contributions sent separately to
[upstream SpannerCG](https://github.com/cloudspannerecosystem/spannercg/blob/main/CONTRIBUTING.md)
follow that project's contribution process.
