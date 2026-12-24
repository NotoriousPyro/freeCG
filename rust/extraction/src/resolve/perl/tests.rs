// Copyright 2026 NotoriousPyro
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

use crate::{files::Files, local::Extractor, resolve};

fn files(sources: &[(&str, &str)]) -> Files {
    let read = |(path, source): &(&str, &str)| {
        let file = Extractor::Recovering.extract_for_resolution(path, "perl", source);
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

const LIB: (&str, &str) = (
    "lib/My/Util.pm",
    "package My::Util;
use strict;
use Exporter 'import';
our @EXPORT = qw(trim);
our @EXPORT_OK = ('slurp', 'LIMIT');
our %EXPORT_TAGS = (io => [qw(slurp)]);
use constant LIMIT => 10;
use constant { RED => 1, BLUE => [2, 3] };

# Cut the space at both ends.
sub trim ($text) { return _strip($text) }
sub slurp { open(my $in, '<', shift) or die; LIMIT }
sub _strip { 1 }
1;
__END__
sub not_code { trim(1) }
",
);

const OWN: [&str; 5] = [
    "lib/My/Util.pm#My::Util -references-> lib/My/Util.pm#My::Util::LIMIT",
    "lib/My/Util.pm#My::Util -references-> lib/My/Util.pm#My::Util::slurp",
    "lib/My/Util.pm#My::Util -references-> lib/My/Util.pm#My::Util::trim",
    "lib/My/Util.pm#My::Util::slurp -calls-> lib/My/Util.pm#My::Util::LIMIT",
    "lib/My/Util.pm#My::Util::trim -calls-> lib/My/Util.pm#My::Util::_strip",
];

fn with_own(own: &[&'static str], more: &[&'static str]) -> Vec<&'static str> {
    own.iter().chain(more).copied().collect()
}

#[test]
fn declarations_have_their_kinds_and_places() {
    let source = "#!/usr/bin/perl
package My::Dog v1.2 {
    use parent -norequire, 'My::Animal';
    our $Count = 0;
    sub new { my ($class, %args) = @_; return bless {%args}, $class }
    sub helper($x, $y = 2) { $x }
}
package My::Cat;
use Moo;
has name => (is => 'ro');
has [qw(age size)] => (is => 'rw');
*alias = sub { 1 };

sub purr;

=head2 purr

Make a sound.

=cut

sub purr { my $self = shift; }
";
    let all = files(&[("a.pl", source)]);
    let nodes = resolve::nodes(all.at(0).1);
    let text = |n: &crate::value::Value, key: &str| n[key].as_str().unwrap_or("").to_owned();
    let found: Vec<_> = nodes
        .map(|n| {
            let (first, last) = (n["startLine"].as_u64(), n["endLine"].as_u64());
            let (kind, name) = (text(n, "kind"), text(n, "qualifiedName"));
            format!("{kind} {name} {}-{}", first.unwrap(), last.unwrap())
        })
        .collect();
    assert_eq!(
        found,
        [
            "file a.pl 1-23",
            "class My::Dog 2-7",
            "variable My::Dog::Count 4-4",
            "method My::Dog::new 5-5",
            "function My::Dog::helper 6-6",
            "class My::Cat 8-22",
            "property My::Cat::name 10-10",
            "property My::Cat::age 11-11",
            "property My::Cat::size 11-11",
            "function My::Cat::alias 12-12",
            "method My::Cat::purr 22-22",
        ]
    );
    let mut nodes = resolve::nodes(all.at(0).1);
    let purr = nodes.find(|n| n["name"] == "purr").unwrap();
    assert_eq!(text(purr, "docstring"), "Make a sound.");
}

#[test]
fn functions_come_from_imports() {
    let script = "use lib 'lib';
use My::Util qw(:io LIMIT);
slurp(LIMIT);
trim(1);
My::Util::trim(2);
my $f = \\&slurp;
&main::own;
sub own { other(1) }
";
    check(
        &[LIB, ("run.pl", script)],
        &with_own(
            &OWN,
            &[
                "run.pl -calls-> lib/My/Util.pm#My::Util::LIMIT",
                "run.pl -calls-> lib/My/Util.pm#My::Util::slurp",
                "run.pl -calls-> lib/My/Util.pm#My::Util::trim",
                "run.pl -calls-> run.pl#own",
                "run.pl -imports-> lib/My/Util.pm",
                "run.pl -imports-> lib/My/Util.pm#My::Util::LIMIT",
                "run.pl -references-> lib/My/Util.pm#My::Util::slurp",
            ],
        ),
    );
    // Without a list all of `@EXPORT`, with an empty one nothing.
    let sources = [
        LIB,
        ("a.t", "use My::Util;\ntrim 1;\nslurp(1);\n"),
        ("b.t", "use My::Util ();\ntrim(1);\n"),
    ];
    check(
        &sources,
        &with_own(
            &OWN,
            &[
                "a.t -calls-> lib/My/Util.pm#My::Util::trim",
                "a.t -imports-> lib/My/Util.pm",
                "b.t -imports-> lib/My/Util.pm",
            ],
        ),
    );
}

const ANIMAL: (&str, &str) = (
    "lib/Animal.pm",
    "package Animal;
sub new { my $class = shift; my $self = bless {}, $class; $self->init; return $self }
sub init { my ($self) = @_; $self }
sub speak { my $self = shift; $self->sound; return $self; }
sub friend { return Dog->new }
",
);

#[test]
fn methods_follow_the_classes() {
    let dog = "package Dog;
use parent 'Animal';
sub sound { print 'wuff' }
sub speak { my $self = shift; $self->SUPER::speak(@_); shift->init; }
";
    let test = "use Dog;
my $dog = Dog->new(name => 1);
$dog->speak->friend->sound;
$dog->{x}->sound;
my $other = make();
$other->print;
is(\"@{[ $dog->init ]}\", 1);
$dog = $other;
$dog->sound;
";
    let own = [
        "lib/Animal.pm#Animal::friend -instantiates-> lib/Dog.pm#Dog",
        "lib/Animal.pm#Animal::friend -calls-> lib/Animal.pm#Animal::new",
        "lib/Animal.pm#Animal::new -calls-> lib/Animal.pm#Animal::init",
        // Only one class below has it.
        "lib/Animal.pm#Animal::speak -calls-> lib/Dog.pm#Dog::sound",
        "lib/Dog.pm#Dog -extends-> lib/Animal.pm#Animal",
        "lib/Dog.pm#Dog::speak -calls-> lib/Animal.pm#Animal::speak",
        // The second `shift` is no object of this class, but only one class has `init`.
        "lib/Dog.pm#Dog::speak -calls-> lib/Animal.pm#Animal::init",
    ];
    check(
        &[ANIMAL, ("lib/Dog.pm", dog), ("t/dog.t", test)],
        &with_own(
            &own,
            &[
                "t/dog.t -calls-> lib/Animal.pm#Animal::init",
                "t/dog.t -calls-> lib/Animal.pm#Animal::new",
                "t/dog.t -calls-> lib/Animal.pm#Animal::friend",
                "t/dog.t -calls-> lib/Dog.pm#Dog::sound",
                "t/dog.t -calls-> lib/Dog.pm#Dog::speak",
                "t/dog.t -imports-> lib/Dog.pm",
                "t/dog.t -instantiates-> lib/Dog.pm#Dog",
            ],
        ),
    );
}

#[test]
fn roles_and_attributes_are_part_of_a_class() {
    let sources = [
        (
            "lib/R.pm",
            "package R;\nuse Moo::Role;\nrequires 'id';\nsub show { my $self = shift; $self->id }\n",
        ),
        (
            "lib/C.pm",
            "package C;\nuse Moo;\nextends 'Base';\nwith 'R';\nhas id => (is => 'ro');\nhas part => (is => 'lazy', builder => '_make');\nsub _make { D->new }\nsub go { my $self = shift; $self->show; $self->part->run; }\n",
        ),
        ("lib/D.pm", "package D;\nuse Moo;\nsub run { 1 }\n"),
    ];
    check(
        &sources,
        &[
            "lib/C.pm#C -extends-> lib/R.pm#R",
            "lib/C.pm#C::_make -instantiates-> lib/D.pm#D",
            "lib/C.pm#C::go -calls-> lib/C.pm#C::part",
            "lib/C.pm#C::go -calls-> lib/D.pm#D::run",
            "lib/C.pm#C::go -calls-> lib/R.pm#R::show",
            "lib/R.pm#R::show -calls-> lib/C.pm#C::id",
        ],
    );
}

#[test]
fn the_methods_called_on_a_value_can_tell_its_class() {
    let sources = [
        ("lib/P.pm", "package P;\nsub new { bless {}, shift }\nsub feed { my $self = shift; return 1 unless @_; return $self }\nsub name { $_[0]{name} }\nsub close($) { 1 }\nsub zip($) { 1 }\n"),
        ("lib/Q.pm", "package Q;\nuse parent 'P';\nsub name { 'q' }\nsub peel { shift->name }\n"),
        // Objects from outside have `zip` too.
        ("a.pl", "sub one { my ($p) = @_; $p->feed(1)->name; }\nsub two { my $q = shift; $q->name; $q->peel }\nsub three { my $x = shift; $x->zip; $x->other }\nsub four { my $x = shift; $x->name }\nsub six { my $x = shift; $x->close }\nsub five { my $s = IO::File->new; $s->zip }\nsub seven { my $x = shift; $x->zip }\n"),
        // What it loads can have objects with one of the methods, but hardly with both.
        ("b.pl", "use DBI;\nsub one { my $x = shift; $x->name }\nsub two { my $x = shift; $x->feed }\nsub three { my $x = shift; $x->feed; $x->name }\n"),
    ];
    check(
        &sources,
        &[
            "a.pl#four -calls-> lib/P.pm#P::name",
            "a.pl#one -calls-> lib/P.pm#P::feed",
            "a.pl#one -calls-> lib/P.pm#P::name",
            "a.pl#two -calls-> lib/Q.pm#Q::name",
            "a.pl#two -calls-> lib/Q.pm#Q::peel",
            "b.pl#three -calls-> lib/P.pm#P::feed",
            "b.pl#three -calls-> lib/P.pm#P::name",
            "lib/Q.pm#Q -extends-> lib/P.pm#P",
            "lib/Q.pm#Q::peel -calls-> lib/Q.pm#Q::name",
        ],
    );
}

#[test]
fn exports_are_read_in_many_forms() {
    let sources = [
        ("lib/A.pm", "package A;\nuse Readonly;\nReadonly::Array our @EXPORT_OK => qw(one two);\nReadonly::Hash our %EXPORT_TAGS => (all => [ @EXPORT_OK ], some => ['two']);\nsub one { 1 }\nsub two { 2 }\n"),
        ("lib/B.pm", "package B;\nour @EXPORT = 'three';\nour @EXPORT_OK = (@EXPORT, 'four');\n$EXPORT_TAGS{more} = \\@EXPORT_OK;\nsub three { 3 }\nsub four { 4 }\n"),
        ("lib/C.pm", "package C;\nour %EXPORT_TAGS = (x => [qw(five)], y => [qw(six)]);\nour @EXPORT = map { @$_ } values %EXPORT_TAGS;\nsub five { 5 }\nsub six { 6 }\n"),
        ("a.pl", "use A ':all';\none();\ntwo();\n"),
        ("b.pl", "use B ':more';\nthree();\nfour();\n"),
        ("c.pl", "use C;\nfive();\nsix();\n"),
    ];
    let found = links(&files(&sources));
    let calls: Vec<_> = found.iter().filter(|l| l.contains("calls")).collect();
    assert_eq!(
        calls,
        [
            "a.pl -calls-> lib/A.pm#A::one",
            "a.pl -calls-> lib/A.pm#A::two",
            "b.pl -calls-> lib/B.pm#B::four",
            "b.pl -calls-> lib/B.pm#B::three",
            "c.pl -calls-> lib/C.pm#C::five",
            "c.pl -calls-> lib/C.pm#C::six",
        ]
    );
}

#[test]
fn sub_exporter_has_groups_and_other_names() {
    let sources = [
        ("lib/A.pm", "package A;\nuse Sub::Exporter -setup => {\n  exports => [ one => two => made => \\'_make', qw(three) ],\n  groups => [ default => [ qw(-all) ] ],\n};\nsub one { 1 }\nsub two { 'K::L' }\nsub three { 3 }\nsub four { 4 }\nsub _make { sub { 5 } }\n"),
        ("lib/B.pm", "package B;\nuse Sub::Exporter;\nSub::Exporter::setup_exporter({ exports => [ 'five', six => sub { \\&_x } ], groups => { some => [ 'five' ], default => [ -some ] } });\nsub five { 5 }\nsub seven { 7 }\n"),
        ("lib/C.pm", "package C;\nuse Sub::Exporter -setup => [ qw(eight) ];\nsub eight { 8 }\n"),
        ("lib/D.pm", "package D;\nuse Moose::Exporter;\nMoose::Exporter->setup_import_methods(with_meta => ['has_it'], as_is => ['nine'], also => 'Moose');\nsub nine { 9 }\n"),
        ("lib/K/L.pm", "package K::L;\nsub new { bless {}, shift }\nsub go { 1 }\n"),
        ("a.pl", "use A;\none();\nfour();\nmade();\ntwo->go;\n"),
        ("b.pl", "use B;\nfive();\nseven();\n"),
        ("c.pl", "use C;\neight();\n"),
        ("d.pl", "use C -all;\neight();\n"),
        ("e.pl", "use C eight => { -as => 'ate' };\nate();\n"),
        ("f.pl", "use A -all => { -prefix => 'a_' };\nuse D;\nnine();\n"),
        ("g.pl", "use A ':all';\nthree();\n"),
    ];
    let found = links(&files(&sources));
    let calls: Vec<_> = found.iter().filter(|l| l.contains("calls")).collect();
    assert_eq!(
        calls,
        [
            "a.pl -calls-> lib/A.pm#A::one",
            "a.pl -calls-> lib/A.pm#A::two",
            "a.pl -calls-> lib/K/L.pm#K::L::go",
            "b.pl -calls-> lib/B.pm#B::five",
            "d.pl -calls-> lib/C.pm#C::eight",
            "e.pl -calls-> lib/C.pm#C::eight",
            "f.pl -calls-> lib/D.pm#D::nine",
            "g.pl -calls-> lib/A.pm#A::three",
        ]
    );
}

#[test]
fn a_method_that_takes_a_class_makes_an_object_of_it() {
    let sources = [
        ("lib/A.pm", "package A;\nsub load { my ($class, $x) = @_; my $self = $x->part('_')->made; return $self }\nsub other { my ($class) = @_; my $self = B->new; return $self }\nsub run { 1 }\n"),
        ("lib/B.pm", "package B;\nsub new { bless {}, shift }\nsub run { 2 }\n"),
        ("a.pl", "my $a = A->load(1);\n$a->run;\n"),
        ("b.pl", "my $b = A->other;\n$b->run;\n"),
    ];
    let found = links(&files(&sources));
    for link in [
        "a.pl -calls-> lib/A.pm#A::run",
        "b.pl -calls-> lib/B.pm#B::run",
    ] {
        assert!(found.iter().any(|l| l == link), "{link}: {found:?}");
    }
    assert_eq!(found.iter().filter(|l| l.contains("::run")).count(), 2);
}

#[test]
fn a_part_of_a_package_can_start_with_a_digit() {
    let sources = [
        (
            "lib/My/7Z.pm",
            "package My::7Z;\nsub open($) { 1 }\nsub list($$;$) { 2 }\n",
        ),
        ("a.pl", "use My::7Z;\nMy::7Z::list(1, 2);\n"),
    ];
    check(
        &sources,
        &[
            "a.pl -calls-> lib/My/7Z.pm#My::7Z::list",
            "a.pl -imports-> lib/My/7Z.pm",
        ],
    );
}

#[test]
fn the_new_class_syntax_is_read() {
    let source = "use v5.38;
use experimental 'class';
class Point { field $x :param = 0; method x { $x } method twice { return $self->x * 2 } }
class Deep :isa(Point) {
    field @list;
    method all { $self->twice }
}
say Deep->new(x => 1)->all;
";
    check(
        &[("p.pl", source)],
        &[
            "p.pl -calls-> p.pl#Deep::all",
            "p.pl -instantiates-> p.pl#Deep",
            "p.pl#Deep -extends-> p.pl#Point",
            "p.pl#Deep::all -calls-> p.pl#Point::twice",
            "p.pl#Point::twice -calls-> p.pl#Point::x",
        ],
    );
}

#[test]
fn text_is_no_code() {
    let source = "sub a { 1 } sub b { 1 } sub c { 2 } sub s1 { 3 }
my $t = <<\"ONE\" . <<~'TWO' . a();
b(); @{[ c() ]}
ONE
    b();
    TWO
my $q = q{ b() } . qq(b()) . 'b()' . $h{s} / 2; # b()
my %m = (b => 1, y => 2); $m{b} =~ s/b()/s1()/e; tr/b()/c()/;
if ($t =~ /b() \\/ /x or $q / 2 / b2()) { split /b()/, $t; }

=pod

b();

=cut

format STDOUT =
@<<< b()
$t
.
a();
";
    check(
        &[("x.pl", source)],
        &[
            "x.pl -calls-> x.pl#a",
            "x.pl -calls-> x.pl#c",
            "x.pl -calls-> x.pl#s1",
        ],
    );
}

#[test]
fn stand_ins_of_tests_serve_no_other_file() {
    let sources = [
        (
            "t/a.t",
            "package Fake; sub run { 1 }\npackage main; Fake->run; Fake::run();\n",
        ),
        ("t/b.t", "package Fake; sub run { 1 }\n"),
        (
            "lib/A.pm",
            "package A;\nsub go { Fake->run; Other::run() }\n",
        ),
        ("t/lib/Other.pm", "package Other;\nsub run { 1 }\n"),
        (
            "t/c.t",
            "use lib 't/lib';\nuse Other;\nOther::run();\nrequire './t/a.pl';\nhelp();\n",
        ),
        ("t/a.pl", "sub help { 1 }\n1;\n"),
    ];
    check(
        &sources,
        &[
            "t/a.t -calls-> t/a.t#Fake::run",
            "t/a.t -references-> t/a.t#Fake",
            "t/c.t -calls-> t/a.pl#help",
            "t/c.t -calls-> t/lib/Other.pm#Other::run",
            "t/c.t -imports-> t/a.pl",
            "t/c.t -imports-> t/lib/Other.pm",
        ],
    );
}

#[test]
fn a_script_without_an_extension_is_known_by_its_first_line() {
    let file = Extractor::Recovering.extract_for_resolution(
        "bin/tool",
        "bash",
        "#!/usr/bin/env perl\nsub run { 1 }\nrun();\n",
    );
    let all: Files = [("bin/tool".to_owned(), file.unwrap())]
        .into_iter()
        .collect();
    assert_eq!(links(&all), ["bin/tool -calls-> bin/tool#run"]);
}

#[test]
fn an_edit_moves_a_link() {
    let mut all = files(&[
        ("lib/A.pm", "package A;\nsub go { 1 }\n"),
        ("lib/B.pm", "package B;\nuse parent 'A';\nsub go { 1 }\n"),
        ("run.pl", "use B;\nB->go;\n"),
    ]);
    let rest = [
        "lib/B.pm#B -extends-> lib/A.pm#A",
        "run.pl -imports-> lib/B.pm",
        "run.pl -references-> lib/B.pm#B",
    ];
    let with = |link: &str| {
        let mut all: Vec<_> = rest.iter().map(|s| (*s).to_owned()).collect();
        all.push(link.into());
        all.sort();
        all
    };
    assert_eq!(links(&all), with("run.pl -calls-> lib/B.pm#B::go"));
    let edited = Extractor::Recovering.extract_for_resolution(
        "lib/B.pm",
        "perl",
        "package B;\nuse parent 'A';\n",
    );
    all.insert("lib/B.pm".into(), edited.unwrap());
    assert_eq!(links(&all), with("run.pl -calls-> lib/A.pm#A::go"));
}

#[test]
fn a_name_replaced_for_a_block_keeps_its_declaration() {
    let source = "package A;
sub setup { 1 }
sub other { 2 }
sub quiet {
    no warnings 'redefine';
    local *setup = sub { other() };
    local *other = \\&setup;
    setup();
}
1;
";
    let found = links(&files(&[("lib/A.pm", source)]));
    // A call and a reference.
    let to = |name: &str| (found.iter()).filter(|l| l.ends_with(name)).count();
    assert_eq!((to("A::setup"), to("A::other")), (2, 1), "{found:?}");
    let files = files(&[("lib/A.pm", source)]);
    let subs = resolve::nodes(&files["lib/A.pm"]);
    let subs = subs.into_iter().filter(|n| n["name"] == "setup");
    assert_eq!(subs.count(), 1);
}
