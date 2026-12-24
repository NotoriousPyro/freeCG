// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

"use strict";
// The Node side of saved.py: what SpannerCG found in single files, and the graphs of the
// publication test. Started as a program, it is the local extractor that the tests of
// FREECG_EXTRACTOR=fallback run: it reads [path, language, text] from stdin.
const fs = require("node:fs");
const path = require("node:path");
const zlib = require("node:zlib");
const {createHash} = require("node:crypto");

// The built program. Only set to ask it again.
const cli = process.env.FREECG_REFERENCE;
const digest = value => createHash("sha256").update(JSON.stringify(value)).digest("hex");
const bare = value => {
    const data = JSON.parse(JSON.stringify(value));
    delete data.durationMs;
    for (const node of data.nodes) delete node.updatedAt;
    return data;
};

class Answers {
    constructor(name) {
        this.file = path.join(__dirname, "saved", name);
        const raw = fs.existsSync(this.file) ? fs.readFileSync(this.file) : Buffer.from("{}");
        this.data = JSON.parse(name.endsWith(".gz") && raw[0] === 0x1f ? zlib.gunzipSync(raw) : raw);
    }
    // `input` is all that the answer depends on. `ask` gets it from the program itself.
    async get(name, input, ask) {
        const key = digest(input);
        if (cli) this.data[name] = {input: key, answer: JSON.parse(JSON.stringify(await ask()))};
        const entry = this.data[name];
        if (entry?.input !== key) {
            throw Error(`${path.basename(this.file)}: ${entry ? "the input changed" : "no saved answer"} for ${name}. See baseline/saved/README.md.`);
        }
        return structuredClone(entry.answer);
    }
    // One line for each answer.
    write() {
        if (!cli) return;
        const lines = Object.keys(this.data).sort().map(k => JSON.stringify(k) + ": " + JSON.stringify(this.data[k]));
        const text = "{\n" + lines.join(",\n") + "\n}\n";
        fs.mkdirSync(path.dirname(this.file), {recursive: true});
        fs.writeFileSync(this.file, this.file.endsWith(".gz") ? zlib.gzipSync(text, {level: 9}) : text);
    }
}

let ready;
// Its grammars, as [table by language, list of languages]. The WASM parsers, not the kernel.
function program() {
    return ready ??= (async () => {
        process.env.SPANNERCG_KERNEL = "0";
        const dist = path.resolve(cli, "../..");
        const grammars = require(path.join(dist, "extraction/grammars"));
        const {LANGUAGES} = require(path.join(dist, "types"));
        await grammars.initGrammars();
        await grammars.loadGrammarsForLanguages(LANGUAGES);
        return {...grammars, LANGUAGES, ...require(path.join(dist, "extraction/tree-sitter"))};
    })();
}

// What the program finds in one file, without times.
const extract = (answers, file, text, language) => answers.get(language + " " + file + " " + digest(text).slice(0, 8),
    [file, language, text], async () => bare((await program()).extractFromSource(file, text, language)));

module.exports = {Answers, cli, program, extract, bare};

if (require.main === module) {
    const [file, language, text] = JSON.parse(fs.readFileSync(0, "utf8"));
    const answers = new Answers("extraction.json");
    extract(answers, file, text, language).then(found => {
        answers.write();
        process.stdout.write(JSON.stringify(found));
    }, () => { process.exitCode = 1; });
}
