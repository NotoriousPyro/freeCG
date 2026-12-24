// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

fn main() {
    println!("cargo:rerun-if-changed=vendor/cfml/common");
    for grammar in [
        "terraform",
        "nix",
        "solidity",
        "erlang",
        "elixir",
        "haskell",
        "pascal",
        "arkts",
        "objc",
        "cobol",
        "vbnet",
        "kotlin",
        "scala",
        "dart",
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
        if grammar == "arkts" {
            build.file(dir.join("src/scanner.c"));
        } else if dir.join("scanner.c").exists() {
            build.file(dir.join("scanner.c"));
        }
        build
            .include(&dir)
            .file(dir.join("parser.c"))
            .std("c11")
            // See .cargo/config.toml, which other builds than ours do not read.
            .flag_if_supported("-fno-strict-aliasing")
            .warnings(false)
            .compile(&format!("tree-sitter-{grammar}"));
    }
}
