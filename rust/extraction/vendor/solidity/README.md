# Solidity grammar

The parser, header and [MIT license](LICENSE) come from
[tree-sitter-solidity at b239a95](https://github.com/JoranHonig/tree-sitter-solidity/tree/b239a95f94cfcc6e7b3e961bc73a28d55e214f02).
Copy src/parser.c and src/tree_sitter/parser.h from that revision, preserving the header directory.
Run `node baseline/decode.cjs --fallback` to check ABI, node kinds, fields and extraction against the WASM reference.
