# Kotlin grammar

[tree-sitter-kotlin 0.3.8](https://github.com/fwcd/tree-sitter-kotlin/tree/0.3.8) is distributed under the [MIT license](LICENSE).
Copy src/parser.c, src/scanner.c and src/tree_sitter/*.h of that version, preserving the header directory. Six lines with a notice of Google stand above parser.c and scanner.c, nothing else is changed.

The crate of this version needs an older tree-sitter than ours. tree-sitter-kotlin-ng is another grammar with other names.

- parser.c without these six lines: SHA-256 54104a7ef1555c265b746c790e0f8bb953cc17806e9df0c3af82f7f62c06a70a
- scanner.c without these six lines: SHA-256 27f73337ec357fc341fa57538f34c14277b0346980c3405dc30beab6202ec6d0
