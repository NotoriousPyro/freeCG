fn main() {
    for grammar in ["terraform", "nix", "solidity", "erlang", "pascal"] {
        let dir = std::path::Path::new("vendor").join(grammar);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut build = cc::Build::new();
        if dir.join("scanner.c").exists() {
            build.file(dir.join("scanner.c"));
        }
        build
            .include(&dir)
            .file(dir.join("parser.c"))
            .std("c11")
            .warnings(false)
            .compile(&format!("tree-sitter-{grammar}"));
    }
}
