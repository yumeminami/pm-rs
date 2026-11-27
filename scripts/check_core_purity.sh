#!/usr/bin/env bash
# Scan pure-core source tokens and report locations, skipping comments and strings.
set -euo pipefail
cd "$(dirname "$0")/.."
out=$(scripts/check_layers.sh --print-core)
[[ -n $out ]] || { echo "error: scripts/layers.txt lists no core crate" >&2; exit 1; }
mapfile -t sources <<<"$out"
for dir in "${sources[@]}"; do
    [[ -d $dir ]] || { echo "error: missing core source directory $dir" >&2; exit 1; }
    [[ -f $dir/lib.rs ]] || { echo "error: core src/lib.rs requires #![no_std] at $dir/lib.rs" >&2; exit 1; }
done
perl -MFile::Find -e '
    use strict;
    use warnings;
    my $found = 0;
    my %roots = map { ("$_/lib.rs", 1) } @ARGV;
    find({ no_chdir => 1, wanted => sub {
        return unless /\.rs\z/ && -f;
        open my $file, "<:encoding(UTF-8)", $_ or die "$_: $!";
        local $/;
        my $source = <$file>;
        my ($depth, $no_std) = (0, 0);
        if ($source =~ /\A\x{FEFF}?#!(?![\t\n\x0B\f\r \x{85}\x{200E}\x{200F}\x{2028}\x{2029}]*\[)/) { print "error: disallowed shebang at $_:1\n"; $found = 1; }
        my $line = 1;
        while ($source =~ m{
            (?(DEFINE)
                (?<gap> (?: [\t\n\x0B\f\r \x{85}\x{200E}\x{200F}\x{2028}\x{2029}] | (?&comment) | //[^\n]*(?:\n|\z) )* )
                (?<comment> /\* (?: (?&comment) | [^*/]+ | /(?!\*) | \*(?!/) )* \*/ )
            )
            (?&comment)
          | //[^\n]*
          | \b(?:br|cr|r)(?<hash>\#*)" .*? "\k<hash>
          | "(?:\\.|[^"\\])*"
          | \x27(?:\\(?:x[0-9A-Fa-f]{2}|u\{[0-9A-Fa-f_]+\}|.)|[^\x27\\\n])\x27
          | \bextern\b (?&gap) crate\b (?&gap) (?:r\#)?alloc\b
          | (?<external> \bextern\b (?&gap) crate\b )
          | (?<include> \binclude(?:_str|_bytes)?\b (?&gap) ! )
          | (?<no_std> \# (?&gap) ! (?&gap) \[ (?&gap) no_std (?&gap) \] )
          | (?<open> [({\[] ) | (?<close> [)}\]] )
          | (?<path> \# (?&gap) (?: ! (?&gap) )? \[ (?&gap) (?:r\#)?path\b )
          | \.\.=? | \. (?&gap) [0-9]+  # ranges and tuple fields, e.g. pair.0.1
          | (?<float> \b[0-9][0-9_]* (?:
                \.[0-9][0-9_]* | \.(?![.\w]) | [eE][+-]?_*[0-9] | f(?:32|64)\b
            ))
          | (?<epoch>\bUNIX_EPOCH\b)
          | \n
        }gsx) {
            my $token = $&;
            $no_std = 1 if defined $+{no_std} && $depth == 0;
            $depth++ if defined $+{open} || defined $+{path};
            $depth-- if defined $+{close};
            my $reason = defined $+{epoch} ? "disallowed constant UNIX_EPOCH"
                       : defined $+{float} ? "disallowed float literal"
                       : defined $+{external} ? "disallowed extern crate"
                       : defined $+{include} ? "disallowed include macro"
                       : defined $+{path} ? "disallowed path attribute" : undef;
            if (defined $reason) {
                print "error: $reason at $_:$line\n";
                $found = 1;
            }
            $line += ($token =~ tr/\n//);
        }
        if ($roots{$_} && !$no_std) {
            print "error: core src/lib.rs requires #![no_std] at $_\n";
            $found = 1;
        }
    }}, @ARGV);
    exit $found;
' "${sources[@]}"
