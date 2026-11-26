#!/usr/bin/env bash
# Permanent layer-rule check (R3). clippy.toml bans are only worth something if
# something notices when they stop biting, e.g. after a config edit. For each M0
# crate this copies the workspace to a temp dir (the working tree is never
# touched), appends ONE forbidden construct at a time to the crate's lib.rs and
# asserts that clippy fails with the expected diagnostic. A rejection with a
# different message (say a typo in the snippet) fails the check too. Controls
# must pass: a clean snippet everywhere, and std::fs in pm-journal (the one
# layer allowed to use it).
set -euo pipefail
cd "$(dirname "$0")/.."

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tar --exclude=./target --exclude=./.git -cf - . | tar -xf - -C "$tmp"
export CARGO_TARGET_DIR="$tmp/target"

rejected=0
controls=0
fail=0

# probe <crate> <expect: PASS | substring of the clippy diagnostic> <label> <snippet>
probe() {
    local crate=$1 expect=$2 label=$3 snippet=$4
    local lib="$tmp/crates/$crate/src/lib.rs"
    cp "$lib" "$tmp/lib.orig"
    printf '\n%s\n' "$snippet" >>"$lib"
    local out rc=0
    out=$(cd "$tmp" && cargo clippy -p "$crate" --locked -- -D warnings 2>&1) || rc=$?
    cp "$tmp/lib.orig" "$lib"
    if [[ $expect == PASS ]]; then
        if ((rc == 0)); then
            controls=$((controls + 1))
            echo "ok   $crate  $label: accepted (control)"
        else
            fail=1
            echo "FAIL $crate  $label: control was rejected" >&2
            echo "$out" >&2
        fi
    elif ((rc != 0)) && grep -qF -- "$expect" <<<"$out"; then
        rejected=$((rejected + 1))
        echo "ok   $crate  $label: rejected"
    else
        fail=1
        echo "FAIL $crate  $label: expected clippy to fail with '$expect' (rc=$rc)" >&2
        echo "$out" >&2
    fi
}

for crate in pm-types pm-codec pm-journal; do
    probe "$crate" PASS clean 'pub fn probe_clean() -> u8 { 1 }'
    probe "$crate" "disallowed type \`std::collections::HashMap\`" HashMap \
        'pub fn probe() -> usize { std::collections::HashMap::<u8, u8>::new().len() }'
    probe "$crate" "disallowed type \`std::collections::HashSet\`" HashSet \
        'pub fn probe() -> usize { std::collections::HashSet::<u8>::new().len() }'
    probe "$crate" "disallowed method \`std::thread::spawn\`" thread-spawn \
        'pub fn probe() { let _ = std::thread::spawn(|| ()); }'
    probe "$crate" "disallowed method \`std::env::var\`" env-var \
        'pub fn probe() { let _ = std::env::var("X"); }'
    probe "$crate" "disallowed type \`std::net::TcpStream\`" net \
        'pub fn probe(s: std::net::TcpStream) { drop(s); }'
    probe "$crate" "unsafe" unsafe-block 'pub fn probe() { unsafe {} }'
done

for crate in pm-types pm-codec; do
    probe "$crate" "floating-point arithmetic detected" float \
        'pub fn probe(a: u64) -> u64 { (a as f64 * 1.5) as u64 }'
    probe "$crate" "disallowed method \`std::time::Instant::now\`" instant-now \
        'pub fn probe() { let _ = std::time::Instant::now(); }'
    probe "$crate" "disallowed method \`std::fs::read\`" fs-read \
        'pub fn probe() { let _ = std::fs::read("x"); }'
done
probe pm-journal PASS fs-read-allowed 'pub fn probe() { let _ = std::fs::read("x"); }'

echo "layer probes: $rejected rejected as expected, $controls controls accepted"
exit "$fail"
