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
    local crate=$1 expect=$2 label=$3 snippet=$4 checker=${5:-clippy}
    local lib="$tmp/crates/$crate/src/lib.rs"
    cp "$lib" "$tmp/lib.orig"
    printf '\n%s\n' "$snippet" >>"$lib"
    local out rc=0
    if [[ $checker == purity ]]; then
        out=$("$tmp/scripts/check_core_purity.sh" 2>&1) || rc=$?
    else
        out=$(cd "$tmp" && cargo clippy -p "$crate" --locked -- -D warnings 2>&1) || rc=$?
    fi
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
    elif ((rc != 0)) && grep -F -- "$expect" <<<"$(grep '^error:' <<<"$out")" >/dev/null; then
        rejected=$((rejected + 1))
        echo "ok   $crate  $label: rejected"
    else
        fail=1
        echo "FAIL $crate  $label: expected clippy to fail with '$expect' (rc=$rc)" >&2
        echo "$out" >&2
    fi
}

unsafe_probe='pub fn probe(x: bool) { if x { unsafe { core::hint::unreachable_unchecked() } } }'
hash_probe='pub fn probe() -> usize { std::collections::HashMap::<u8, u8>::new().len() }'

# Both RandomState paths resolve to the same definition and Clippy rule.
type_probe() {
    probe "$crate" "disallowed type \`${2:-$1}\`" "$1" "pub struct P { pub x: $1 }"
}
method_probe() {
    probe "$crate" "disallowed method \`$1\`" "$1" "pub fn probe() { let _ = $1($2); }"
}

for crate in pm-types pm-codec pm-journal; do
    probe "$crate" PASS clean 'pub fn probe_clean() -> u8 { 1 }'
    probe "$crate" 'used `unwrap()` on an `Option` value' unwrap_used \
        'pub fn probe(x: Option<u8>) -> u8 { x.unwrap() }'
    probe "$crate" 'used `expect()` on an `Option` value' expect_used \
        'pub fn probe(x: Option<u8>) -> u8 { x.expect("missing") }'
    probe "$crate" 'indexing may panic' indexing_slicing \
        'pub fn probe(xs: &[u8]) -> u8 { xs[0] }'
    probe "$crate" '`panic` should not be present in production code' panic \
        'pub fn probe() { panic!("x"); }'
    probe "$crate" 'usage of the `unreachable!` macro' unreachable \
        'pub fn probe() -> u8 { unreachable!() }'
    probe "$crate" '`todo` should not be present in production code' todo \
        'pub fn probe() { todo!() }'
    probe "$crate" '`unimplemented` should not be present in production code' unimplemented \
        'pub fn probe() { unimplemented!() }'
    probe "$crate" 'arithmetic operation that can potentially result in unexpected side-effects' arithmetic_side_effects \
        'pub fn probe(x: u32, y: u32) -> u32 { x + y }'
    probe "$crate" 'casting `u64` to `u32` may truncate the value' cast_possible_truncation \
        'pub fn probe(x: u64) -> u32 { x as u32 }'
    probe "$crate" 'using a potentially dangerous silent `as` conversion' as_conversions \
        'pub fn probe(x: u64) -> u32 { x as u32 }'
    probe "$crate" 'indexing into a string may panic if the index is within a UTF-8 character' string_slice \
        'pub fn probe(s: &str) -> &str { &s[1..] }'
    probe "$crate" "disallowed type \`std::collections::HashMap\`" HashMap \
        "$hash_probe"
    probe "$crate" "disallowed type \`std::collections::HashSet\`" HashSet \
        'pub fn probe() -> usize { std::collections::HashSet::<u8>::new().len() }'
    probe "$crate" "disallowed method \`std::thread::spawn\`" thread-spawn \
        'pub fn probe() { let _ = std::thread::spawn(|| ()); }'
    probe "$crate" "disallowed method \`std::env::var\`" env-var \
        'pub fn probe() { let _ = std::env::var("X"); }'
    probe "$crate" "disallowed type \`std::net::TcpStream\`" net \
        'pub fn probe(s: std::net::TcpStream) { drop(s); }'
    probe "$crate" 'usage of an `unsafe` block' unsafe-block "$unsafe_probe"
    for ty in std::process::Command std::thread::Builder std::os::unix::net::{UnixStream,UnixListener,UnixDatagram}; do
        type_probe "$ty"
    done
    for ty in std::{hash,collections::hash_map}::RandomState; do
        type_probe "$ty" std::hash::RandomState
    done
    probe "$crate" 'disallowed type `std::net::ToSocketAddrs`' ToSocketAddrs 'pub fn probe<T: std::net::ToSocketAddrs>() {}'
    method_probe std::process::exit 0
    method_probe std::thread::scope '|_| ()'
    method_probe std::thread::sleep 'Default::default()'
    for method in args args_os vars vars_os current_dir; do method_probe "std::env::$method" ''; done
    method_probe std::env::set_var '"X", "Y"'
done

# Establish a clean scan before injecting any constant so only the snippet can fail.
"$tmp/scripts/check_core_purity.sh"
for crate in pm-types pm-codec; do
    for ty in f32 f64; do type_probe "$ty"; done
    probe "$crate" 'disallowed type `f64`' parse-float 'pub fn probe() { let _ = "1.5".parse::<f64>(); }'
    for method in read_dir metadata remove_dir_all create_dir symlink_metadata; do method_probe "std::fs::$method" '"x"'; done
    for method in copy rename; do method_probe "std::fs::$method" '"x", "y"'; done
    for method in exists metadata; do method_probe "std::path::Path::$method" 'std::path::Path::new("x")'; done
    probe "$crate" 'disallowed constant UNIX_EPOCH' epoch 'pub fn probe() { let _ = std::time::UNIX_EPOCH; }' purity
    probe "$crate" 'disallowed method `std::time::SystemTime::elapsed`' epoch-elapsed 'pub fn probe() { let _ = std::time::UNIX_EPOCH.elapsed(); }'
    probe "$crate" 'disallowed method `std::time::Instant::elapsed`' instant-elapsed 'pub fn probe(t: std::time::Instant) { let _ = t.elapsed(); }'
    probe "$crate" "floating-point arithmetic detected" float \
        'pub fn probe(a: u64) -> u64 { (a as f64 * 1.5) as u64 }'
    probe "$crate" "disallowed method \`std::time::Instant::now\`" instant-now \
        'pub fn probe() { let _ = std::time::Instant::now(); }'
    probe "$crate" "disallowed method \`std::fs::read\`" fs-read \
        'pub fn probe() { let _ = std::fs::read("x"); }'
done
probe pm-journal PASS fs-read-allowed 'pub fn probe() { let _ = std::fs::read("x"); }'

probe pm-codec PASS BTreeMap 'pub struct P(pub std::collections::BTreeMap<u8, u8>);'

# Require successful compilation after mutation so an unrelated error cannot
# masquerade as evidence that the removed rule caused the original rejection.
cd "$tmp"
sed -i.bak '/^unsafe_code = "forbid"$/d' Cargo.toml
for lib in crates/pm-{types,codec,journal}/src/lib.rs; do
    sed -i.bak '/^#!\[forbid(unsafe_code)\]$/d' "$lib"
done
probe pm-codec PASS unsafe-without-rule "$unsafe_probe"
mv Cargo.toml.bak Cargo.toml
for lib in crates/pm-{types,codec,journal}/src/lib.rs; do mv "$lib.bak" "$lib"; done
config=crates/pm-codec/clippy.toml
mv "$config" "$config.bak"
: >"$config"
probe pm-codec PASS HashMap-without-rule "$hash_probe"
mv "$config.bak" "$config"
if ((fail == 0)); then echo "self-test: probes depend on the rules"; fi

echo "layer probes: $rejected rejected as expected, $controls controls accepted"
exit "$fail"
