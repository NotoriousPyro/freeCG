# Native language coverage and fallback limits

- v23 handles Delphi DFM/FMX forms.
- v24 handles Terraform using a [regenerated ABI 14 parser](../vendor/terraform/README.md) and directory-scoped resolution.
- v25 handles Nix with the [ABI 15 parser](../vendor/nix/README.md), static imports, calls and option references.
- v26 handles Solidity with the [ABI 14 parser](../vendor/solidity/README.md), imports, inheritance and calls.
- v27 handles Erlang, including OTP resources and behaviour dispatch.
- v28 adds Pascal units and links form events to methods.
- v29 handles CFML tags, bare scripts, embedded queries and calls.
- v30 handles VB.NET declarations, construction, inheritance and calls.
- v31 handles COBOL programs, paragraphs and copybooks.
- v33 adds Objective-C and ArkTS. All 41 inventory samples now run natively. Keep fallback for unsupported syntax and parser recovery.
- v54 adds Lean 4, which the reference does not have. [Why it has no grammar](../README.md#lean).
- v56 adds SQL, which the reference does not have either. [Why it has no grammar](../README.md#sql).
- v57 and v58 change no grammar.
- v59 adds Elixir with the [ABI 14 parser](../vendor/elixir/README.md) of its own team. The reference does not have it.
- v60 adds Haskell with an [ABI 14 parser](../vendor/haskell/README.md). The reference does not have it.
- The original grammar inventory below was collected at 742a3ef.

## Evidence

Paths in `src/` and `__tests__/` are SpannerCG's, last in this repository at commit
[81d52de](https://github.com/getfreecg/freeCG/tree/81d52de1b65946a29bb6f006cddd33e96178d35c). Extractor paths are under `src/extraction/languages/` unless noted. "Core" is
`src/extraction/tree-sitter.ts`. WASM sizes indicate relative parser size only.

| Language | What the reference does | Grammar origin, WASM size | Port cost and blocker |
|---|---|---|---|
| pascal, forms only | `src/extraction/dfm-extractor.ts`, selected by extension in `extractFromSource` (Core 6721) | None | **Implemented.** Regex, line scan and a stack |
| pascal, units | `pascal.ts` plus `visitPascalNode` (Core 6132) | Vendored, revision not recorded in `grammars.ts`, 0.7 MB | Implemented with a [metadata-matched parser](../vendor/pascal/README.md) |
| terraform | `terraform.ts`, 675 lines, all in `visitNode` (211). Blocks, locals, module wiring, `.tfvars` | tree-sitter-hcl 1.2.0, terraform dialect, 0.09 MB | **Implemented.** Local module wiring and directory-scoped references |
| nix | `nix.ts`, 332 lines, all in `visitNode` (197) | nix-community 3d0173d, regenerated with CLI 0.25.10 to ABI 15, 0.08 MB | **Implemented.** Regenerated from the pinned grammar |
| erlang | `erlang.ts` plus a call branch (Core 3760). Merges clauses, reads exports, handles `.app` terms | WhatsApp a4edabc, ABI 14, 0.4 MB | **Implemented.** Verified grammar metadata, modules and behaviour dispatch |
| solidity | `solidity.ts`, 290 lines, plus generic Core paths | tree-sitter-wasms 0.1.13, JoranHonig b239a95, 0.4 MB | **Implemented.** Fixture covers switching base contracts and replay |
| arkts | `arkts.ts` spreads `typescriptExtractor`, adds structs and decorators. Core 4010 adds UI calls | tree-sitter-arkts 0.2.0, 4.4 MB | Implemented with the [ArkTS grammar](../vendor/arkts/README.md) |
| objc | `objc.ts`, 185 lines, plus generic Core paths | tree-sitter-wasms 0.1.13, `^2.1.0`, 7.7 MB | Implemented with [2.1.0](../vendor/objc/README.md) and header detection |
| vbnet | `vbnet.ts` plus Core 3713, 4615, 4688 and 5566 | Upstream 538b708 plus `rust/extraction/vendor/vbnet/upstream.patch`, 6.5 MB | Implemented with the [regenerated parser](../vendor/vbnet/README.md) |
| cobol | `cobol.ts`, 535 lines, plus free-format `preParse` (459) | Upstream e99dbdc plus `rust/extraction/vendor/cobol/upstream.patch`, 16.4 MB | Implemented with the [patched native scanner](../vendor/cobol/README.md) |
| cfscript | `cfscript.ts`, reached through `CfmlExtractor` so unnamed components take the file name | Vendored, revision not recorded, 2.2 MB | Implemented for standalone scripts and embedded bodies |
| cfml | `src/extraction/cfml-extractor.ts`, 502 lines. Tag walk that delegates script and query bodies | Vendored, revision not recorded, 2.7 MB | Implemented using [three matched grammar tables](../vendor/cfml/README.md) |
| cfquery | `cfquery.ts`, call expressions only | Vendored, revision not recorded, 2.4 MB | Implemented for embedded SQL expressions |

### Tempting shortcuts to reject

- **ArkTS through the TypeScript grammar.** It has no `struct_declaration` or
  `arkui_component_expression`. One UI node carries a whole attribute chain, so
  `Column() { Text('a').fontSize(1).onClick(this.go) }` must yield calls to
  `Column`, `Text`, `.fontSize`, `.onClick` and `go`. The existing `tsjs` walker
  is reusable only once the ArkTS grammar is linked.
- **CFScript through the JavaScript grammar.** `component`, access modifiers,
  typed parameters and dotted imports have different node types.
- **CFML tags without the script grammar.** This would drop calls from
  `<cfscript>` without reporting it. Defer the whole file instead.
- **Hand-parsing `.app.src` or `.tfvars` first.** Both have small formats and
  emit only file-level references. Without `.erl` or `.tf` support their
  targets do not exist.

## Delphi forms

[The form extractor](../src/forms/mod.rs) runs for Pascal paths ending in
.dfm or .fmx, ignoring extension case. Bare dotfiles still defer.
The v28 inventory includes Pascal units as well as forms.

### Porting traps

- Split on `\n` only. A trailing `\r` counts towards `endColumn`.
- Columns are UTF-16 units. `\w` is ASCII. `\s` and `trimEnd` use JavaScript
  whitespace, which includes U+FEFF and excludes U+0085. `mybatis/mod.rs`
  already has a suitable class.
- Keep keywords case-sensitive.
- Components have `startLine == endLine`. Do not extend them to `end`.
- Edges have only `source`, `target` and `kind`. References have no `filePath`
  or `language`.
- Preserve the scanner's quirks for parity, listed below as cases 4 to 6.

### Regression scenarios

Cases 1 to 9 were observed from the reference. Cases 10 and 11 are covered by Rust tests and the four-state form replay. Case 12 is covered by the Pascal replay.

| # | Input | Expected |
|---|---|---|
| 1 | Nested `object A: TA` / `object B: TB [0]` with CRLF, `OnCreate = Go` in A, `OnClick = Hit` in B | file contains A, A contains B. `Go` from A at 2:0, `Hit` from B at 4:0. A ends at column 13 |
| 2 | Path `f/A.dfm`, `object A: TA\nend` | IDs `file:a439e5bd88f7df6b39fe8f3b732fb52d` and `component:ee44f8897390029317eb204c2c213c7f` |
| 3 | `Columns = <` with an item containing `OnClick = Hidden`, closed by `end>`, then `OnShow = Seen` | Only `Seen` |
| 4 | Collection nested in a collection, `OnInner = Leak` after the inner `end>` | `Leak` and later `OnShow` both attach to A. The first `>` ends skipping |
| 5 | Untyped `object TLabel` containing `OnClick = X`, then `end`, then `object C: TC` | No TLabel node. `X` attaches to A. C attaches to the file, not A |
| 6 | Surplus `end` lines before and after objects | No failure. Later objects attach to the file |
| 7 | `OnA = Mod.Handler`, `onclick = lower`, `OnB = nil` | Only `nil`, as a reference |
| 8 | Leading U+FEFF, U+0085 before `OnA`, U+00A0 before `OnB` | A is found. `OnB` matches, `OnA` does not |
| 9 | Name `Éa`; trailing comment with an emoji; empty file; content starting `TPF0` | `Éa` is skipped. Emoji counts as two columns. The other two yield just a file node |
| 10 | `A.DFM`, `A.Fmx`, `.dfm`, `A.pas` | Only the dotfile defers for valid samples |
| 11 | Rename a handler and a component, delete the form, restore it, restart | Native graph equals a fresh graph for the form, with no stale nodes |
| 12 | `Form1.pas` beside `Form1.dfm` | Check handler and unit-to-form links on restore |

SpannerCG's own tests of these forms start at
`__tests__/extraction.test.ts:4982`.

## Remaining coverage

Exercise macro-heavy Objective-C headers, Swift bridges, ArkUI imports and
larger projects. The [inventory](../coverage/README.md) describes the replay limits.

## Limits

- The parser checks establish matching grammar metadata and selected outputs. Full table equivalence remains unproven.
- CI compares with the [saved answers](../../../baseline/saved/README.md) of the reference.
