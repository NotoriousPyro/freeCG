# Terraform grammar

The scanner and grammar come from
[dialects/terraform/src at v1.2.0](https://github.com/tree-sitter-grammars/tree-sitter-hcl/tree/fad991865fee927dd1de5e172fb3f08ac674d914/dialects/terraform/src)
under the [Apache 2.0 license](LICENSE). The npm package
`@tree-sitter-grammars/tree-sitter-hcl@1.2.0` identifies the same commit.
Its Terraform WASM matches the pinned reference byte for byte (SHA-256
`0d9ef3ae926acc0411bfecba9b34df4ea659061917b96455570a45a70824e890`).
The tagged parser uses ABI 15. To match the WASM ABI 14, regenerate the
parser and header from the tagged grammar with Tree-sitter CLI 0.25.6
inside `dialects/terraform` using `tree-sitter generate --abi 14 src/grammar.json`.
Copy `src/parser.c`, `src/tree_sitter/parser.h` and the unmodified
`src/scanner.c` into this directory, preserving the header subdirectory.
Run the decode parity test to compare grammar metadata and extraction.
