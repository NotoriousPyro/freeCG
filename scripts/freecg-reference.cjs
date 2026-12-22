// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

"use strict";
// Local migration bridge. Read source bytes only from stdin, never from the
// working tree. Match the TypeScript WASM oracle even when a kernel is present.
process.env.SPANNERCG_KERNEL = "0";
const {readFileSync} = require("node:fs");
const {initGrammars, loadGrammarsForLanguages} = require("../dist/extraction/grammars");
const {extractFromSource} = require("../dist/extraction/tree-sitter");

async function main() {
    const [file, language, source] = JSON.parse(readFileSync(0, "utf8"));
    await initGrammars();
    await loadGrammarsForLanguages([language]);
    const result = extractFromSource(file, source, language);
    process.stdout.write(JSON.stringify(result));
}
main().catch(() => { process.exitCode = 1; });
