fn main() {
    for grammar in ["terraform", "nix"] {
        let dir = std::path::Path::new("vendor").join(grammar);
        println!("cargo:rerun-if-changed={}", dir.display());
        cc::Build::new()
            .include(&dir)
            .file(dir.join("parser.c"))
            .file(dir.join("scanner.c"))
            .std("c11")
            .warnings(false)
            .compile(&format!("tree-sitter-{grammar}"));
    }
}
