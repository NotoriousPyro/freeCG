# Nix grammar

[tree-sitter-nix at 3d0173d](https://github.com/nix-community/tree-sitter-nix/tree/3d0173d903e630b6e14d17f1cf79488791379ded) is distributed under the [MIT license](LICENSE).
The upstream parser uses ABI 13. The pinned TypeScript reference uses ABI 15.

Run Tree-sitter CLI 0.25.10 with `tree-sitter generate --abi 15 src/grammar.json`
at the root of that revision. Copy src/parser.c, src/tree_sitter/parser.h
and src/scanner.c here, preserving the header subdirectory.
Run `node baseline/decode.cjs --fallback` to compare native grammar metadata
and extraction with the pinned WASM.
