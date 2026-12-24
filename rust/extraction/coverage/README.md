# Coverage inventory: supported upstream languages

Paths in `src/` are SpannerCG's, last in this repository at commit
[81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c).

`coverage.json` lists every supported upstream language (41 of the 42 `LANGUAGES`
entries in `src/types.ts`; `unknown` is excluded because `isLanguageSupported()`
returns false for it) and Elixir, Haskell, Emacs Lisp, Lean, SQL, HCL, PowerShell, Bash, Perl, HTML, CSS and Gradle, which only the workspace has (`"reference": false`), with a primary extension where applicable, a sample and an optional expected symbol.
The `native` flag records successful extraction of that sample by the Rust workspace.
Use `node baseline/decode.cjs --fallback` to reproduce the comparison.

Evidence sources (read-only):

- `src/types.ts` - `LANGUAGES` const array (the upstream language union, 42 entries
  including `unknown`).
- `src/extraction/grammars.ts` - `WASM_GRAMMAR_FILES` (32 wasm-grammar languages),
  `EXTENSION_MAP`, `GrammarLanguage` exclusion type, `isLanguageSupported()`,
  `isFileLevelOnlyLanguage()`, `getSupportedLanguages()`, special-path helpers
  (`isPlayRoutesFile`, `isShopifyLiquidJson`, `isErlangAppFile`), and
  `detectLanguage()` content sniffing.
- `rust/extraction/src/walkers/langs.rs` - native `grammar_for()` mapping. At commit 52b80f8 it was
  `codegraph-kernel/src/langs.rs`, with the list of its 20 languages.
- `src/extraction/languages/index.ts` - TS `EXTRACTORS` registry (31 grammar-backed
  extractor configs; cfml handled by a separate custom extractor).

## Mapping limitations

1. **The kernel and the workspace have different scopes.** The original kernel
   lists 20 languages. The workspace links 13 more grammars and handles nine
   languages of the reference through custom extractors or file tracking. Four
   more extractors read Elixir, Haskell, Lean and SQL, and eight read HCL, PowerShell, Bash, Perl, HTML, CSS, Emacs Lisp and Gradle. All 53 samples run
   natively. Individual files can still be refused for their syntax.

2. **`unknown` is declared but unsupported.** It is in the `LANGUAGES` union (so it
   is a valid `Language` value and appears in `filesByLanguage` typing) but
   `isLanguageSupported('unknown')` is false and it has no extension mapping; it is
   excluded from `coverage.json`.

3. **`jsx` is an alias, not a grammar.** It reuses the javascript grammar on both the
   wasm side (`WASM_GRAMMAR_FILES`) and the kernel side (`grammar_for`), while `tsx`
   has its own grammar (`tree-sitter-tsx.wasm` / `LANGUAGE_TSX`).

4. **`cfquery` has a grammar but no extension.** No `EXTENSION_MAP` entry routes a
   file directly to `cfquery`; it is reached only as the `<cfquery>` SQL body
   injected from `cfml` files (`expandGrammarLanguages`). Its `extension` field is
   null. Its sample checks a script call inside a SQL expression.

5. **Extension collisions resolved by content or filename, not extension.** `.h`
   defaults to C then sniffs for C++/Objective-C; `conf/routes` and `*.routes` route
   to `yaml` (Play resolver, no grammar); `templates|sections/*.json` route to
   `liquid`; `*.app`/`*.app.src` route to `erlang`. Dialect extensions fold into
   existing languages: `.metal`/`.cu`/`.cuh` -> cpp (with blanking pre-passes),
   `.xsjs`/`.xsjslib` -> javascript, Drupal `.module`/`.install`/`.theme`/`.inc` ->
   php.

6. **`getSupportedLanguages()` under-reports.** It returns the 32 wasm languages
   plus only `svelte`/`vue`/`astro`/`liquid` (36 total), silently omitting `razor`,
   `yaml`, `twig`, `xml`, and `properties` even though `isLanguageSupported()` returns
   true for each. Consumers needing the full supported set must use
   `isLanguageSupported()` over `LANGUAGES`, not `getSupportedLanguages()`.

7. **File-level-only languages carry no symbol.** `yaml`, `twig`, and
   `properties` (`isFileLevelOnlyLanguage`) emit zero symbol nodes; their `symbol`
   fields in `coverage.json` are null.
   `xml` emits nodes only for MyBatis `<mapper namespace="...">` shapes.

8. **Grammar checks have limits.** The twelve additional grammars are checked
   against the WASM ABI, state counts, ordered symbol names and field names.
   Matching these tables does not prove identical parse recovery.

9. **Project overrides can add mappings.** `spannercg.json` custom
   extension-to-language overrides extend `EXTENSION_MAP` at detect/index time
   (`detectLanguage`, `isSourceFile`); this inventory covers built-in mappings only.
