# Coverage inventory: supported upstream languages

`coverage.json` lists every supported upstream language (41 of the 42 `LANGUAGES`
entries in `src/types.ts`; `unknown` is excluded because `isLanguageSupported()`
returns false for it) with its primary extension, whether the native Rust kernel
(`codegraph-kernel/src/langs.rs`) can extract it, a small valid sample with a named
declaration, the declaration symbol, and mapping notes.

Evidence sources (read-only):

- `src/types.ts` - `LANGUAGES` const array (the upstream language union, 42 entries
  including `unknown`).
- `src/extraction/grammars.ts` - `WASM_GRAMMAR_FILES` (32 wasm-grammar languages),
  `EXTENSION_MAP`, `GrammarLanguage` exclusion type, `isLanguageSupported()`,
  `isFileLevelOnlyLanguage()`, `getSupportedLanguages()`, special-path helpers
  (`isPlayRoutesFile`, `isShopifyLiquidJson`, `isErlangAppFile`), and
  `detectLanguage()` content sniffing.
- `codegraph-kernel/src/langs.rs` - native `LANGUAGES` (20 languages) and
  `grammar_for()` mapping.
- `src/extraction/languages/index.ts` - TS `EXTRACTORS` registry (31 grammar-backed
  extractor configs; cfml handled by a separate custom extractor).

## Mapping limitations

1. **Two-tier support, not one.** Only 20 of the 41 supported languages are native
   to the kernel (`langs.rs` `LANGUAGES`). The other 21 are fallback-only: 12 parse
   via wasm grammars (`arkts`, `pascal`, `objc`, `solidity`, `nix`, `cfml`,
   `cfscript`, `cfquery`, `cobol`, `vbnet`, `erlang`, `terraform`) and 9 have no
   tree-sitter grammar at all (`svelte`, `vue`, `astro`, `liquid`, `razor`, `yaml`,
   `twig`, `xml`, `properties` - custom extractors or file-level tracking).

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
   null and its `symbol` is a query parameter, not a declaration.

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
   fields in `coverage.json` are representative keys, not extracted declarations.
   `xml` emits nodes only for MyBatis `<mapper namespace="...">` shapes.

8. **Native/wasm grammar parity is asserted per language, not wholesale.** Vendored
   wasm and kernel crates are sha-matched for the kernel-parity languages, but the
   fallback-only wasm languages have no kernel counterpart, so their grammar
   revisions can drift from anything native without any test catching it.

9. **Project overrides can add mappings.** `spannercg.json` custom
   extension-to-language overrides extend `EXTENSION_MAP` at detect/index time
   (`detectLanguage`, `isSourceFile`); this inventory covers built-in mappings only.
