# Audit of the 12 remaining language deferrals

The initial survey at 742a3ef used source inspection and the built TypeScript reference. The v23 form tests now compare both implementations.

## Conclusion

1. **Delphi DFM/FMX forms** have a native extractor in v23. They are routed as `pascal`, but the
   reference parses them with a 167-line regex extractor and no grammar. They
   yield real component nodes, containment and event-handler references.
2. This covers only forms. `.pas`, `.dpr`, `.dpk` and `.lpr` must
   still defer, and the deferral count stays at 12.
3. No deferred language can reuse a grammar already in the kernel. Each of the
   12 loads its own WASM grammar, and none has parser source in
   `codegraph-kernel/third_party` or a crate in the local Cargo registry.
4. After forms, Terraform is the best full-language candidate, then Nix. Both
   need grammar source added first.

`rust/extraction/src/lib.rs` still returns `defer:` for the 12 general language samples. None should join the
empty-result branch used for YAML, Twig and properties, because the reference
emits symbols or references for every one of them.

## Evidence

Extractor paths are under `src/extraction/languages/` unless noted. "Core" is
`src/extraction/tree-sitter.ts`. WASM sizes indicate relative parser size only.

| Language | What the reference does | Grammar origin, WASM size | Port cost and blocker |
|---|---|---|---|
| pascal, forms only | `src/extraction/dfm-extractor.ts`, selected by extension in `extractFromSource` (Core 6721) | None | **Implemented.** Regex, line scan and a stack |
| pascal, units | `pascal.ts` plus `visitPascalNode` (Core 6132) | Vendored, revision not recorded in `grammars.ts`, 0.7 MB | Medium. Find the grammar revision |
| terraform | `terraform.ts`, 675 lines, all in `visitNode` (211). Blocks, locals, module wiring, `.tfvars` | tree-sitter-hcl 1.2.0, terraform dialect, 0.09 MB | Medium. Self-contained walker. Useful edges also need `resolution/frameworks/terraform.ts` |
| nix | `nix.ts`, 332 lines, all in `visitNode` (197) | nix-community 3d0173d, regenerated with CLI 0.25.10 to ABI 15, 0.08 MB | Medium. Upstream's checked-in parser is ABI 13, so the regenerated C is needed |
| erlang | `erlang.ts` plus a call branch (Core 3760). Merges clauses, reads exports, handles `.app` terms | WhatsApp grammar, revision not recorded, 0.4 MB | Medium to high. Resolver has module-only rules (`name-matcher.ts` 2398) |
| solidity | `solidity.ts`, 290 lines, plus generic Core paths | tree-sitter-wasms 0.1.13, JoranHonig b239a95, 0.4 MB | Medium. Revision is known |
| arkts | `arkts.ts` spreads `typescriptExtractor`, adds structs and decorators. Core 4010 adds UI calls | tree-sitter-arkts 0.2.0, 4.4 MB | High. See below |
| objc | `objc.ts`, 185 lines, plus generic Core paths | tree-sitter-wasms 0.1.13, `^2.1.0`, 7.7 MB | High. Exact revision unpinned. Also needs `.h` sniffing |
| vbnet | `vbnet.ts` plus Core 3713, 4615, 4688 and 5566 | Upstream 538b708 plus `docs/grammars/tree-sitter-vbnet.patch`, 6.5 MB | High. Generate patched C first |
| cobol | `cobol.ts`, 535 lines, plus free-format `preParse` (459) | Upstream e99dbdc plus `docs/grammars/tree-sitter-cobol.patch`, 16.4 MB | High. Generate patched C first |
| cfscript | `cfscript.ts`, reached through `CfmlExtractor` so unnamed components take the file name | Vendored, revision not recorded, 2.2 MB | Medium to high. First step for the CFML family |
| cfml | `src/extraction/cfml-extractor.ts`, 502 lines. Tag walk that delegates script and query bodies | Vendored, revision not recorded, 2.7 MB | High. Needs all three grammars |
| cfquery | `cfquery.ts`, call expressions only | Vendored, revision not recorded, 2.4 MB | No file extension. Only useful inside cfml |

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
.dfm or .fmx, ignoring extension case. Bare dotfiles and Pascal units
still defer at extraction. Worktree inventory includes the forms only.
The v23 cache scope invalidates old inventories. Keep Pascal marked as
deferred in the general language matrix. The form tests run separately.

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

Cases 1 to 9 were observed from the reference. Cases 10 and 11 are covered by Rust tests and the four-state form replay. Case 12 remains a gap.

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
| 10 | `A.DFM`, `A.Fmx`, `.dfm`, `A.pas` | First two native, last two `defer:` |
| 11 | Rename a handler and a component, delete the form, restore it, restart | Native graph equals a fresh graph for the form, with no stale nodes |
| 12 | `Form1.pas` beside `Form1.dfm` | Records the known gap below rather than claiming parity |

Existing reference tests worth porting start at
`__tests__/extraction.test.ts:4982`.

### Known gap after this slice

Handler references remain unresolved. Their targets are methods in deferred
`.pas` files, and `resolve/mod.rs` has no Pascal arm. The unit-to-form edge
(`pascalFormEdges`, `src/resolution/callback-synthesizer.ts:2252`) also needs
the `.pas` file node. So a form-only graph can match the reference, while a
form plus unit project cannot. Report this as form extraction, not Delphi
support.

## Order after forms

1. **Terraform.** Compact grammar with a named release and a self-contained
   walker. Ship it with the same-directory resolver, otherwise generic name
   matching can link unrelated modules.
2. **Nix.** Similar shape, once the regenerated parser C is reproduced.
3. **Solidity**, then **Erlang** and **Pascal units** after their revisions are
   identified.
4. **CFScript**, then CFML with CFQuery together.
5. **ArkTS, Objective-C, VB.NET and COBOL.** Larger grammars, core branches or
   patched sources.

For each, match the native node-kind table to the WASM grammar before porting,
as `__tests__/kernel-grammar-parity.test.ts` does today.

## Limits

- Grammar sources and crates were checked locally only. Whether a compatible
  crate is published was not checked.
- Port cost is a judgement from reading the code, not a measurement.
- The initial survey used the existing `dist`. CI rebuilds the reference for parity tests.
