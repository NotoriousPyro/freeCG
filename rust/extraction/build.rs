fn main() {
    println!("cargo:rerun-if-changed=vendor/terraform");
    cc::Build::new()
        .include("vendor/terraform")
        .file("vendor/terraform/parser.c")
        .file("vendor/terraform/scanner.c")
        .std("c11")
        .warnings(false)
        .compile("tree-sitter-terraform");
}
