# arkts grammar

[tree-sitter-arkts 0.2.0](https://registry.npmjs.org/tree-sitter-arkts/-/tree-sitter-arkts-0.2.0.tgz) supplies the generated sources under its [license](LICENSE). Copy src/parser.c and src/tree_sitter/parser.h from the package. Also copy src/scanner.c and common/scanner.h preserving these two subdirectories. The package WASM and pinned WASM both have SHA256 db0812971109457d22b3fe9dcdb1cd8e614fba2a338e220670bd254485753623. Check ABI, states, symbols and fields against the pinned WASM with `node baseline/decode.cjs --fallback`.
