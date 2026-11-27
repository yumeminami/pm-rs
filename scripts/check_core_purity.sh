#!/usr/bin/env bash
# Scan pure-core source tokens and report locations, skipping comments and strings.
set -euo pipefail
cd "$(dirname "$0")/.."
mapfile -t sources < <(awk '$1 !~ /^#/ && $2 == "core" {print "crates/" $1 "/src"}' scripts/layers.txt)
(( ${#sources[@]} )) || { echo "error: scripts/layers.txt lists no core crate" >&2; exit 1; }
perl -MFile::Find -e '
    use strict;
    use warnings;
    my $found = 0;
    find({ no_chdir => 1, wanted => sub {
        return unless /\.rs\z/ && -f;
        open my $file, "<:encoding(UTF-8)", $_ or die "$_: $!";
        local $/;
        my $source = <$file>;
        my $line = 1;
        while ($source =~ m{
            (?(DEFINE)
                (?<gap> (?: \s | (?&comment) | //[^\n]*(?:\n|\z) )* )
                (?<comment> /\* (?: (?&comment) | [^*/]+ | /(?!\*) | \*(?!/) )* \*/ )
            )
            (?&comment)
          | //[^\n]*
          | \b(?:br|cr|r)(?<hash>\#*)" .*? "\k<hash>
          | "(?:\\.|[^"\\])*"
          | \x27(?:\\.|[^\x27\\\n])\x27
          | \bextern\b (?&gap) crate\b (?&gap) (?:r\#)?alloc\b
          | (?<external> \bextern\b (?&gap) crate\b )
          | (?<include> \binclude(?:_str|_bytes)?\b (?&gap) ! )
          | (?<path> \# (?&gap) (?: ! (?&gap) )? \[ (?&gap) (?:r\#)?path\b )
          | \.\.=? | \. (?&gap) [0-9]+  # ranges and tuple fields, e.g. pair.0.1
          | (?<float> \b[0-9][0-9_]* (?:
                \.[0-9][0-9_]* | \.(?![.\w]) | [eE][+-]?_*[0-9] | f(?:32|64)\b
            ))
          | (?<epoch>\bUNIX_EPOCH\b)
          | \n
        }gsx) {
            my $token = $&;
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
    }}, @ARGV);
    exit $found;
' "${sources[@]}"
