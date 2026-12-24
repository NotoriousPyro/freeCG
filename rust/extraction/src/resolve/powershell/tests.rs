// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Native.extract_for_resolution(path, "powershell", source);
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
fn commands_go_by_the_nearest_place() {
    let sources = [
        ("mod/Tool.psd1", "@{\n  RootModule = 'Tool.psm1'\n  FunctionsToExport = @('Get-One', 'Get-Two')\n}\n"),
        ("mod/Tool.psm1", "foreach ($f in Get-ChildItem $PSScriptRoot/public/*.ps1) { . $f }\nSet-Alias -Name g1 -Value Get-One\n"),
        (
            "mod/public/one.ps1",
            r#"function Get-One {
  param([string]$Name = (Get-Two), [switch]$All)
  function Inner { 1 }
  get-two -Path "$(Inner)" @args | ForEach-Object { GET-TWO }
  $x = if ($All) { Get-Two } else { {} }
  Write-Host $x; Invoke-Expression 'Get-Two'; & $cmd; $h = @{ A = Get-Two; B = 1 }
}
"#,
        ),
        ("mod/public/two.ps1", "Function Get-Two { Inner; Write-Host 'x' }\nfunction Write-Host { }\n"),
        (
            "tests/one.Tests.ps1",
            r#"Import-Module "$PSScriptRoot/../mod/Tool.psd1" -Force
. (Join-Path $PSScriptRoot 'help.ps1')
Describe 'One' {
  BeforeAll { function Local { } }
  It 'works' {
    Mock Get-Two { }
    g1 -Name 'x' | Should -Be 1
    Local
    Should -Invoke -CommandName Get-Two -Times 1
  }
}
"#,
        ),
        ("tests/help.ps1", "function Help { & \"$PSScriptRoot\\..\\build.ps1\" }\n"),
        ("build.ps1", ". ./missing.ps1\nget-item x\n"),
        ("far.ps1", "Write-Host 'a'\n"),
    ];
    let one = "mod/public/one.ps1#Get-One";
    let two = "mod/public/two.ps1#Get-Two";
    let test = "tests/one.Tests.ps1#One::works";
    let line = |from: &str, kind: &str, to: &str| format!("{from} -{kind}-> {to}");
    let expected = [
        line("mod/Tool.psd1", "imports", "mod/Tool.psm1"),
        line("mod/Tool.psd1", "references", one),
        line("mod/Tool.psd1", "references", two),
        line("mod/Tool.psm1", "references", one),
        line(one, "calls", two),
        line(one, "calls", "mod/public/one.ps1#Inner"),
        line(one, "calls", "mod/public/two.ps1#Write-Host"),
        line(two, "calls", "mod/public/two.ps1#Write-Host"),
        line("tests/help.ps1#Help", "calls", "build.ps1"),
        line("tests/one.Tests.ps1", "imports", "mod/Tool.psd1"),
        line("tests/one.Tests.ps1", "imports", "tests/help.ps1"),
        line(test, "calls", one),
        line(test, "calls", "tests/one.Tests.ps1#Local"),
        line(test, "references", two),
    ];
    check(&sources, &expected.each_ref().map(String::as_str));
}

#[test]
fn members_go_by_the_type_that_is_written() {
    let sources = [
        (
            "a.psm1",
            r#"using module ./b.psm1
enum Color { Red; Blue = 2 }
class Car : Base {
  [Engine]$Engine
  [Wheel[]]$Wheels
  static [int]$Count = 0
  Car([string]$name) : base($name) { $this.Engine = [Engine]::new() }
  [void] Go([int]$a, [bool]$b = $false) {
    $this.Engine.Start().Check($a)
    function Deep { }
    Deep; $z = [List[Wheel]]::new()
    foreach ($w in $this.Wheels) { $w.Turn(1) }
    $this.Shared(); [Car]::Make('x'); $this.Unknown.Run()
    switch ([Color]::Red) { 'a' { 1 } default { [Car]::Count } }
  }
  static [Car] Make([string]$n) { return [Car]::new($n) }
}
function Test-Car([Car]$car) {
  $x = New-Object -TypeName Car -ArgumentList 'a'
  $x.Go(1, $true); $car.Go(1)
  $y = Get-It; $y.Go()
  $z = [Car]::Make('a')
  $z.Shared()
}
"#,
        ),
        (
            "b.psm1",
            r#"class Base { Base([string]$n) {} [void] Shared() {} }
class Engine { [Engine] Start() { return $this } [void] Check([int]$a) {} }
class Wheel { [void] Turn([int]$n) {} [void] Turn([int]$n, [int]$m) {} }
"#,
        ),
    ];
    let line = |from: &str, kind: &str, to: &str| format!("a.psm1{from} -{kind}-> {to}");
    let expected = [
        line("", "imports", "b.psm1"),
        line("#Car", "extends", "b.psm1#Base"),
        line("#Car", "references", "b.psm1#Engine"),
        line("#Car", "references", "b.psm1#Wheel"),
        line("#Car", "references", "a.psm1#Car"),
        line("#Car::Car", "instantiates", "b.psm1#Engine"),
        line("#Car::Go", "calls", "b.psm1#Engine::Start"),
        line("#Car::Go", "calls", "b.psm1#Engine::Check"),
        line("#Car::Go", "calls", "b.psm1#Wheel::Turn"),
        line("#Car::Go", "calls", "b.psm1#Base::Shared"),
        line("#Car::Go", "calls", "a.psm1#Car::Make"),
        line("#Car::Go", "calls", "a.psm1#Deep"),
        line("#Car::Go", "references", "b.psm1#Wheel"),
        line("#Car::Go", "references", "a.psm1#Car"),
        line("#Car::Go", "references", "a.psm1#Car::Count"),
        line("#Car::Go", "references", "a.psm1#Color"),
        line("#Car::Go", "references", "a.psm1#Color::Red"),
        line("#Car::Make", "instantiates", "a.psm1#Car"),
        line("#Test-Car", "references", "a.psm1#Car"),
        line("#Test-Car", "instantiates", "a.psm1#Car"),
        line("#Test-Car", "calls", "a.psm1#Car::Go"),
        line("#Test-Car", "calls", "a.psm1#Car::Make"),
        line("#Test-Car", "calls", "b.psm1#Base::Shared"),
        "b.psm1#Engine -references-> b.psm1#Engine".into(),
    ];
    check(&sources, &expected.each_ref().map(String::as_str));
}

#[test]
fn a_script_block_keeps_its_functions() {
    let sources = [
        ("lib.ps1", "function Get-Work { Send-It; Get-Real }\nfunction Get-Real { }\n"),
        (
            "Lib.Tests.ps1",
            "Describe $name {\n  BeforeAll {\n    function Send-It { }\n  }\n  It 'one' {\n    function Get-Real { }\n    Send-It\n    Get-Real\n  }\n  It 'two' {\n    Get-Real\n  }\n  Send-It\n}\nSend-It\n",
        ),
    ];
    check(
        &sources,
        &[
            "lib.ps1#Get-Work -calls-> lib.ps1#Get-Real",
            "Lib.Tests.ps1 -calls-> Lib.Tests.ps1#Send-It",
            "Lib.Tests.ps1#one -calls-> Lib.Tests.ps1#Send-It",
            "Lib.Tests.ps1#one -calls-> Lib.Tests.ps1#Get-Real",
            "Lib.Tests.ps1#two -calls-> lib.ps1#Get-Real",
        ],
    );
}

#[test]
fn an_edit_moves_a_link() {
    let mut all = files(&[
        ("a.ps1", ". $PSScriptRoot\\b.ps1\nRun-It\n"),
        ("b.ps1", "function Run-It { }\n"),
        ("c.ps1", "function Run-It { }\n"),
    ]);
    assert!(links(&all).contains(&"a.ps1 -calls-> b.ps1#Run-It".into()));
    // The loaded file loses the name, and one other file has it.
    let new = files(&[("b.ps1", "function Stop-It { }\n")]);
    all.remove("b.ps1");
    all.insert("b.ps1".into(), new.at(0).1.clone());
    assert_eq!(
        links(&all),
        ["a.ps1 -calls-> c.ps1#Run-It", "a.ps1 -imports-> b.ps1"]
    );
}

#[test]
fn an_overload_goes_by_the_types_of_the_arguments() {
    let all = files(&[(
        "a.psm1",
        r#"enum Color { Red }
class Log {
  [void] Say([Color]$c, [string]$t) { }
  [void] Say([string]$a, [string]$t) { }
  [void] Go($x) {
    $this.Say([Color]::Red, "a $x")
    $this.Say('a', 'b')
    $this.Say($x, $x)
  }
}
"#,
    )]);
    let ids: Vec<_> = resolve::nodes(all.at(0).1)
        .filter(|n| n["name"] == "Say")
        .collect();
    let edges = resolve::resolve(&all).edges;
    let found = edges.iter().filter(|e| e["kind"] == "calls").map(|e| {
        let target = ids.iter().find(|n| n["id"] == e["target"]).unwrap();
        (
            e["line"].as_u64().unwrap(),
            target["startLine"].as_u64().unwrap(),
        )
    });
    assert_eq!(found.collect::<Vec<_>>(), [(6, 3), (7, 4)]);
}
