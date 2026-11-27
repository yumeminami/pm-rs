#!/usr/bin/env bash
# Accept the reviewed fixture, then test one change per fresh workspace.
# Each bad edge, core restriction and membership mismatch must name its rule.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
fixture=scripts/fixtures/layers_good
root=$tmp/control
cp -R "$fixture" "$root"
check() {
    scripts/check_layers.sh --root "$root" --table "$root/layers.txt"
}
check
controls=1
rejected=0
reject() {
    local expect=$1 out rc=0
    shift
    root=$tmp/case-$rejected
    cp -R "$fixture" "$root"
    "$@"
    out=$(check 2>&1) || rc=$?
    if [[ $rc != 1 ]] || ! grep -Fxq "error: $expect" <<<"$out"; then
        printf 'expected error: %s (exit 1), got exit %s\n%s\n' "$expect" "$rc" "$out" >&2
        exit 1
    fi
    rejected=$((rejected + 1))
}
append() {
    local file=$1
    shift
    printf '%s\n' "$@" >>"$root/$file"
}
dep() {
    local crate=$1 section=$2 name=$3 path=$4
    append "crates/$crate/Cargo.toml" "[$section]" "$name = { path = \"$path\" }"
}
new_member() {
    cp -R "$root/crates/pm-types" "$root/crates/pm-bad"
    sed -i 's/pm-types/pm-bad/' "$root/crates/pm-bad/Cargo.toml"
    dep pm-bad dependencies pm-codec ../pm-codec
}
reject 'pm-types: core forbids normal dependency pm-journal' dep pm-types dependencies pm-journal ../pm-journal
reject 'pm-types: core forbids normal dependency tokio' append crates/pm-types/Cargo.toml \
    '[target."cfg(windows)".dependencies]' 'runtime = { package = "tokio", path = "../../vendor/tokio" }'
reject 'pm-types: core forbids build dependency pm-codec' dep pm-types build-dependencies pm-codec ../pm-codec
reject 'pm-types: core forbids custom-build targets' append crates/pm-types/build.rs 'fn main() {}'
reject 'pm-types: core forbids features' append crates/pm-types/Cargo.toml '[features]' 'hidden = []'
remove_no_std() {
    sed -i '/^#!\[no_std\]$/d' "$root/crates/pm-types/src/lib.rs"
}
reject 'pm-types: core src/lib.rs requires #![no_std]' remove_no_std
reject 'pm-types: core forbids dev dependency pm-journal' dep pm-types dev-dependencies pm-journal ../pm-journal
reject 'pm-sign: sign forbids normal dependency tokio' append crates/pm-sign/Cargo.toml 'tokio = { path = "../../vendor/tokio" }'
reject 'pm-sign: sign forbids normal dependency pm-journal' append crates/pm-sign/Cargo.toml 'pm-journal = { path = "../pm-journal" }'
reject 'pm-journal: stdio forbids normal dependency tokio' dep pm-journal dependencies tokio ../../vendor/tokio
reject 'pm-journal: stdio forbids normal dependency pm-sign' dep pm-journal dependencies pm-sign ../pm-sign
reject 'pm-bad: workspace member missing from layer table' new_member
reject 'pm-missing: table entry is not a workspace member' append layers.txt 'pm-missing core'
echo "layer checks: $rejected rejected as expected, $controls controls accepted"
