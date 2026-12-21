# COBOL grammar

The [upstream source](https://github.com/yutaro-sakamoto/tree-sitter-cobol/tree/e99dbdc3d800d5fa2796476efd60af91f6b43d93) includes the [license](LICENSE). Apply the [repository patch](../../../../docs/grammars/tree-sitter-cobol.patch) with LF line endings and use the [rebuild configuration](../../../../docs/grammars/tree-sitter-cobol.md).

For this native build use tree-sitter CLI 0.25.10 and `tree-sitter generate --abi 14`. Copy src/parser.c, src/scanner.c and src/tree_sitter/parser.h and trim trailing spaces. The native scanner uses the keyword table length as a compile-time constant for MSVC. Failed candidates stop advancing immediately so shorter keywords cannot be read past their terminators. Use `node baseline/decode.cjs --fallback` to compare the parser with WASM. Both have 9,362 states, 1,178 symbols and 112 fields.
