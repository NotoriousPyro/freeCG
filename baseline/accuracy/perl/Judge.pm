# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# Loaded into every perl of a test run by PERL5OPT=-MJudge. Judge.xs says what the rows are.
# At the end it asks Perl what the names mean, and adds
# N  each function that a package has at the end, with the place it came from
# I  the classes of a package in the order in which Perl looks for a method
# L  the first and last line of a sub, from %DB::sub
# Q  the file of each module that was loaded
package Judge;
use mro ();
require XSLoader;
our $VERSION = '1';
XSLoader::load('Judge', $VERSION);
my $own = $$;
my $out = $ENV{JUDGE_OUT};
my $done;
if ($out) { $^P |= 0x10; start() }

sub stashes {
    my ($name, $stash, $seen, $all) = @_;
    return if $seen->{$stash + 0}++;
    push @$all, $name if length $name;
    for my $key (keys %$stash) {
        next unless $key =~ /^(\w+)::$/ and $1 ne 'main' and ref \$stash->{$key} eq 'GLOB' and *{$stash->{$key}}{HASH};
        stashes(length $name ? "$name\::$1" : $1, *{$stash->{$key}}{HASH}, $seen, $all);
    }
}

sub report {
    return if $done++ or !$out;
    stop();
    no strict 'refs';
    local ($@, $!, $?);
    open my $to, '>', "$out/$$-" . time . "-" . int(rand 1e6) . ".tsv" or return;
    binmode $to;
    my @functions = functions();
    while (my ($row, $means) = splice @functions, 0, 2) { print $to "$row\t$means\n" }
    my (@all, %dir);
    for my $row (keys %{rows()}) {
        next if $row =~ /^F\t/;
        if ($row =~ /^S\t/) {
            my @part = split /\t/, $row;
            my ($class, $name) = @part[5, 2];
            $class =~ s/::$//; $class =~ s/^::|^main:://;
            my $means;
            if ($name !~ /::/ and $class =~ /^\w+(::\w+)*$/) {
                for my $up (@{mro::get_linear_isa($class)}, 'UNIVERSAL') {
                    next unless defined &{"$up\::$name"};
                    $means = about_sub(\&{"$up\::$name"}); last;
                }
            }
            $row .= "\t" . ($means // '-');
        }
        print $to "$row\n";
    }
    push @all, 'main';
    stashes('', \%main::, {}, \@all);
    for my $package (@all) {
        my $stash = \%{"$package\::"};
        my @isa = @{mro::get_linear_isa($package)};
        print $to join("\t", 'I', @isa), "\n" if @isa > 1;
        for my $name (keys %$stash) {
            next if $name =~ /::$/ or $name !~ /^\w+$/ or !defined &{"$package\::$name"};
            print $to join("\t", 'N', $package, $name, about_sub(\&{"$package\::$name"})), "\n";
        }
    }
    print $to "L\t$_\t$DB::sub{$_}\n" for keys %DB::sub;
    print $to "Q\t$_\t$INC{$_}\n" for grep defined $INC{$_}, keys %INC;
    close $to;
}
CHECK { report() if $^C }
END { report() }
1;
