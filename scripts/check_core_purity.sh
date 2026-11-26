#!/usr/bin/env bash
# Catch explicit UNIX_EPOCH uses, including imports, in pure-core Rust files.
# Clippy cannot list constants. Skip comments and literals, preserve line numbers,
# and fail with each source location instead of banning the word in documentation.
set -euo pipefail
cd "$(dirname "$0")/.."
perl -MFile::Find -e '
    use strict;
    use warnings;
    my $found = 0;
    find({ no_chdir => 1, wanted => sub {
        return unless /\.rs\z/ && -f;
        open my $file, "<", $_ or die "$_: $!";
        local $/;
        my $source = <$file>;
        my $line = 1;
        while ($source =~ m{
            (?<comment> /\* (?: (?&comment) | [^*/]+ | /(?!\*) | \*(?!/) )* \*/ )
          | //[^\n]*
          | \b(?:br|cr|r)(?<hash>\#*)" .*? "\k<hash>
          | "(?:\\.|[^"\\])*"
          | \x27(?:\\.|[^\x27\\\n])\x27
          | (?<epoch>\bUNIX_EPOCH\b)
          | \n
        }gsx) {
            my $token = $&;
            if (defined $+{epoch}) {
                print "error: disallowed constant UNIX_EPOCH at $_:$line\n";
                $found = 1;
            }
            $line += ($token =~ tr/\n//);
        }
    }}, @ARGV);
    exit $found;
' crates/{pm-types,pm-codec}/src
