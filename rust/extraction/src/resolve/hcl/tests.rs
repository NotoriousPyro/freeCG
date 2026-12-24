// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn language(path: &str) -> &'static str {
    if path.ends_with(".tf") {
        "terraform"
    } else {
        "hcl"
    }
}

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Native.extract_for_resolution(path, language(path), source);
        (path.to_string(), file.unwrap())
    };
    sources.iter().map(read).collect()
}

/// Links as `source -kind-> target`, by the qualified names and lines of both.
fn links(files: &Files) -> Vec<String> {
    let name = |id: &str| {
        let nodes = files.values().flat_map(resolve::nodes);
        let node = nodes.into_iter().find(|n| n["id"] == id).unwrap();
        let text = |key: &str| node[key].as_str().unwrap().to_owned();
        match node["kind"].as_str().unwrap() {
            "file" => text("qualifiedName"),
            _ => format!("{}#{}", text("filePath"), text("qualifiedName")),
        }
    };
    let edges = resolve::resolve(files).edges;
    let mut found: Vec<_> = edges
        .iter()
        .map(|e| {
            let end = |key: &str| name(e[key].as_str().unwrap());
            format!(
                "{} -{}-> {}",
                end("source"),
                e["kind"].as_str().unwrap(),
                end("target")
            )
        })
        .collect();
    found.sort();
    found.dedup();
    found
}

fn check(sources: &[(&str, &str)], expected: &[&str]) {
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(links(&files(sources)), expected);
}

#[test]
fn terragrunt_follows_paths_that_are_known() {
    let sources = [
        ("root.hcl", "locals {\n  region = \"eu\"\n}\n"),
        ("prod/env.hcl", "locals {\n  env = \"prod\"\n}\n"),
        ("_env/app.hcl", "terraform {\n  source = \"${dirname(find_in_parent_folders(\"root.hcl\"))}/modules//app\"\n}\n"),
        ("modules/app/main.tf", "variable \"size\" {}\nvariable \"net\" {}\n"),
        ("modules/vpc/main.tf", "variable \"cidr\" {}\noutput \"id\" {\n  value = 1\n}\n"),
        (
            "prod/vpc/terragrunt.hcl",
            "terraform {\n  source = \"../../modules/vpc?ref=v1\"\n}\ninputs = {\n  cidr = \"10.0.0.0/16\"\n}\n",
        ),
        (
            "prod/app/terragrunt.hcl",
            r#"include "root" {
  path   = find_in_parent_folders("root.hcl")
  expose = true
}
include "app" {
  path = "${get_terragrunt_dir()}/../../_env/app.hcl"
}
locals {
  vars = read_terragrunt_config(find_in_parent_folders("env.hcl"))
  env  = local.vars.locals.env
  far  = read_terragrunt_config("${get_env("DIR")}/env.hcl")
}
dependency "vpc" {
  config_path = "../vpc"
}
dependency "gone" {
  config_path = "../gone"
}
inputs = {
  size = "${local.env}-${include.root.locals.region}"
  net  = dependency.vpc.outputs.id
  none = local.nowhere
}
"#,
        ),
    ];
    let app = "prod/app/terragrunt.hcl";
    let line = |from: &str, kind: &str, to: &str| format!("{app}#{from} -{kind}-> {to}");
    let expected = [
        line("dependency.vpc", "imports", "prod/vpc/terragrunt.hcl"),
        line("include.app", "imports", "_env/app.hcl"),
        line("include.root", "imports", "root.hcl"),
        line("inputs", "references", "modules/app/main.tf#var.net"),
        line("inputs", "references", "modules/app/main.tf#var.size"),
        line("inputs", "references", "modules/vpc/main.tf#output.id"),
        line(
            "inputs",
            "references",
            "prod/app/terragrunt.hcl#dependency.vpc",
        ),
        line(
            "inputs",
            "references",
            "prod/app/terragrunt.hcl#include.root",
        ),
        line("inputs", "references", "prod/app/terragrunt.hcl#local.env"),
        line("inputs", "references", "root.hcl#local.region"),
        line(
            "local.env",
            "references",
            "prod/app/terragrunt.hcl#local.vars",
        ),
        line("local.env", "references", "prod/env.hcl#local.env"),
        line("local.vars", "imports", "prod/env.hcl"),
        "prod/vpc/terragrunt.hcl -imports-> modules/vpc/main.tf".into(),
        "prod/vpc/terragrunt.hcl#inputs -references-> modules/vpc/main.tf#var.cidr".into(),
        "_env/app.hcl -imports-> modules/app/main.tf".into(),
    ];
    check(&sources, &expected.each_ref().map(String::as_str));
}

#[test]
fn packer_shares_the_names_of_a_folder() {
    let sources = [
        (
            "os/vars.pkr.hcl",
            "variable \"name\" {}\nlocals {\n  out = \"x-${var.name}\"\n}\n",
        ),
        ("os/a.pkrvars.hcl", "name = \"debian\"\n"),
        ("other/vars.pkr.hcl", "variable \"other\" {}\n"),
        (
            "os/build.pkr.hcl",
            r#"source "docker" "one" {
  image = local.out
}
build {
  name    = "all"
  sources = ["source.docker.one", "docker.two"]
  source "source.docker.one" {}
  provisioner "shell" {
    inline = ["echo ${var.name} ${var.other} ${build.ID}"]
  }
}
"#,
        ),
    ];
    check(
        &sources,
        &[
            "os/a.pkrvars.hcl -references-> os/vars.pkr.hcl#var.name",
            "os/build.pkr.hcl -references-> os/build.pkr.hcl#source.docker.one",
            "os/build.pkr.hcl -references-> os/vars.pkr.hcl#var.name",
            "os/build.pkr.hcl#source.docker.one -references-> os/vars.pkr.hcl#local.out",
            "os/vars.pkr.hcl#local.out -references-> os/vars.pkr.hcl#var.name",
        ],
    );
}

#[test]
fn nomad_and_tests_of_terraform() {
    let sources = [
        ("jobs/a.nomad.hcl", "variable \"tag\" {}\njob \"a\" {\n  group \"g\" {\n    task \"t\" {\n      image = var.tag\n    }\n  }\n}\n"),
        ("jobs/b.nomad.hcl", "job \"b\" {\n  image = var.tag\n}\n"),
        ("m/main.tf", "variable \"n\" {}\noutput \"o\" {\n  value = 1\n}\n"),
        ("m/tests/a.tftest.hcl", "run \"one\" {\n  assert {\n    condition = output.o == var.n\n  }\n}\n"),
    ];
    check(
        &sources,
        &[
            "jobs/a.nomad.hcl#task.t -references-> jobs/a.nomad.hcl#var.tag",
            "m/tests/a.tftest.hcl#run.one -references-> m/main.tf#output.o",
            "m/tests/a.tftest.hcl#run.one -references-> m/main.tf#var.n",
        ],
    );
}
