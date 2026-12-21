fn main() {
    for grammar in ["terraform", "nix", "solidity", "erlang"] {
        let dir = std::path::Path::new("vendor").join(grammar);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut build = cc::Build::new();
        if grammar != "solidity" {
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
