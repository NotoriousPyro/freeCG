fn main() {
    println!("cargo:rerun-if-changed=vendor/cfml/common");
    for grammar in [
        "terraform",
        "nix",
        "solidity",
        "erlang",
        "pascal",
        "cobol",
        "vbnet",
        "cfml",
        "cfscript",
        "cfquery",
    ] {
        let vendor = std::path::Path::new("vendor");
        let dir = match grammar {
            "cfml" | "cfscript" | "cfquery" => vendor.join("cfml").join(grammar).join("src"),
            _ => vendor.join(grammar),
        };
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
