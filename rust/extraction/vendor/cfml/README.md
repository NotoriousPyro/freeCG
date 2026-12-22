# CFML, CFScript and CFQuery

These parsers and scanners come from [cfmleditor/tree-sitter-cfml v0.26.30](https://github.com/cfmleditor/tree-sitter-cfml/tree/776f83d82440aeb05d163bc454e88890a8a99870) under its [MIT license](LICENSE).

Copy each dialect's src/parser.c, src/scanner.c and src/tree_sitter headers together with common/scanner.h and common/tag.h. Preserve the directory layout for relative includes. Two blank lines in the CFScript scanner have trailing spaces removed.

The original WASM build revision is unknown. Run `node baseline/decode.cjs --fallback` to check ABI, state counts, symbol names and field names against those builds.
