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
    scripts/check_layers.sh --root "$root" --table "$root/layers.txt" "$@"
}
controls=0
check
controls=$((controls + 1))
printed=$(check --print-core)
[[ $printed == $'crates/pm-codec/src\ncrates/pm-types/src' ]] || { echo "unexpected core directories" >&2; exit 1; }
controls=$((controls + 1))
rejected=0
reject() {
    local expect=$1 out rc=0
    shift
    root=$tmp/case-$rejected
    cp -R "$fixture" "$root"
    local -a checker=(check)
    "$@"
    out=$("${checker[@]}" 2>&1) || rc=$?
    local line
    while IFS= read -r line; do
        if [[ $rc != 1 ]] || ! grep -Fxq "error: $line" <<<"$out"; then
            printf 'expected error: %s (exit 1), got exit %s\n%s\n' "$expect" "$rc" "$out" >&2
            exit 1
        fi
    done <<<"$expect"
    rejected=$((rejected + 1))
}
append() {
    local file=$1
    shift
    printf '%s\n' "$@" >>"$root/$file"
}
dep() {
    local crate=$1 section=$2 name=$3 path=$4
    local manifest="crates/$crate/Cargo.toml"
    if ! grep -Fxq "[$section]" "$root/$manifest"; then append "$manifest" "[$section]"; fi
    append "$manifest" "$name = { path = \"$path\"${5:+, $5} }"
}
sha2_dep() {
    dep "$1" "$2" sha2 ../../vendor/sha2 "$3"
}
pinned='version = "=0.10.9", default-features = false'
external_sha2() {
    # Cargo requires normal and dev declarations of sha2 to use the same source.
    sed -i '/^sha2 = /d' "$root/crates/pm-codec/Cargo.toml"
    append crates/pm-codec/Cargo.toml "sha2 = { $1 }"
}
override_sha2() {
    external_sha2 "$pinned"
    append Cargo.toml "$1" "$2"
}
external_sha2 "$pinned"
check
controls=$((controls + 1))
source_error='pm-codec: core requires sha2 from registry+https://github.com/rust-lang/crates.io-index'
pin_error='pm-codec: core requires sha2 pinned to =0.10.9'
reject "$source_error" sha2_dep pm-codec dependencies "$pinned"
reject "$source_error" external_sha2 "git = \"https://github.com/RustCrypto/hashes\", $pinned"
reject 'pm-codec: core forbids a [patch] entry for sha2' override_sha2 '[patch.crates-io]' 'sha2 = { path = "vendor/sha2" }'
reject 'pm-codec: core forbids a [replace] entry for sha2' override_sha2 '[replace]' '"sha2:0.10.9" = { path = "vendor/sha2" }'
reject "$pin_error" external_sha2 'version = "0.10", default-features = false'
reject "$pin_error" external_sha2 'version = "0.10.9", default-features = false'
reject "$pin_error" external_sha2 'version = "=0.11.2", default-features = false'
reject 'pm-codec: core requires sha2 with default-features = false' external_sha2 'version = "=0.10.9"'
reject 'pm-codec: core requires sha2 without extra features' external_sha2 "$pinned, features = [\"oid\"]"
reject 'pm-codec: core forbids normal dependency sha2' sha2_dep pm-codec dependencies "$pinned, optional = true"
reject 'pm-codec: core forbids normal dependency sha2' sha2_dep pm-codec 'target."cfg(windows)".dependencies' "$pinned"
reject 'pm-types: core forbids normal dependency sha2' sha2_dep pm-types dependencies "$pinned"
reject 'pm-codec: core forbids normal dependency k256' dep pm-codec dependencies k256 ../../vendor/k256
reject 'pm-codec: core forbids build dependency sha2' sha2_dep pm-codec build-dependencies "$pinned"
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
    mkdir "$root/scripts"
    cp scripts/check_{core_purity,layers}.sh "$root/layers.txt" "$root/scripts/"
    (cd "$root" && cargo generate-lockfile --offline)
    checker=("$root/scripts/check_core_purity.sh")
    sed -i '/^#!\[no_std\]$/d' "$root/crates/pm-types/src/lib.rs"
}
reject 'core src/lib.rs requires #![no_std] at crates/pm-types/src/lib.rs' remove_no_std
reject 'pm-types: core forbids dev dependency pm-journal' dep pm-types dev-dependencies pm-journal ../pm-journal
reject 'pm-sign: sign forbids normal dependency tokio' append crates/pm-sign/Cargo.toml 'tokio = { path = "../../vendor/tokio" }'
reject 'pm-sign: sign forbids normal dependency pm-journal' append crates/pm-sign/Cargo.toml 'pm-journal = { path = "../pm-journal" }'
reject 'pm-journal: stdio forbids normal dependency tokio' dep pm-journal dependencies tokio ../../vendor/tokio
reject 'pm-journal: stdio forbids normal dependency pm-sign' dep pm-journal dependencies pm-sign ../pm-sign
reject $'pm-bad: workspace member missing from layer table\npm-bad: unclassified member depends on workspace crate pm-codec' new_member
reject 'pm-missing: table entry is not a workspace member' append layers.txt 'pm-missing core'
reject 'pm-codec: duplicate layer entry' append layers.txt 'pm-codec core'
invalid() {
    local value=$1 repr=$2
    reject "invalid layer entry on line 10: '$repr'" append layers.txt "$value"
}
invalid $'# comment\r' '# comment\r'
invalid 'pm-codec core extra' 'pm-codec core extra'
invalid 'pm-codec core#c' 'pm-codec core#c'
invalid $'pm-codec core\r' 'pm-codec core\r'
invalid $'pm-codec\u00a0core' 'pm-codec\xa0core'
reject 'pm-venue: edge forbids normal dependency pm-engine' dep pm-venue dependencies pm-engine ../pm-engine
reject 'pm-venue: edge forbids dev dependency pm-itest' dep pm-venue dev-dependencies pm-itest ../pm-itest
reject 'pm-types: core forbids dev dependency tokio' dep pm-types dev-dependencies tokio ../../vendor/tokio
cp -R "$fixture/crates/pm-types" "$tmp/spoof"
sed -i 's/pm-types/pm-codec/' "$tmp/spoof/Cargo.toml"
spoof() {
    sed -i "s|../pm-codec|$tmp/spoof|" "$root/crates/pm-journal/Cargo.toml"
}
reject 'pm-journal: stdio forbids normal dependency pm-codec' spoof
alternate_lib() {
    cp "$root/crates/pm-types/src/"{lib,real}.rs
    append crates/pm-types/Cargo.toml '[lib]' 'path = "src/real.rs"'
}
reject 'pm-types: core requires exactly one lib target at src/lib.rs' alternate_lib
target_file() {
    local path="$root/crates/pm-types/$1"
    mkdir -p "$(dirname "$path")"
    echo 'fn main() {}' >"$path"
}
reject 'pm-types: core forbids bin targets' target_file src/main.rs
reject 'pm-types: core forbids bin targets' target_file src/bin/x.rs
reject 'pm-types: core forbids proc-macro targets' append crates/pm-types/Cargo.toml '[lib]' 'proc-macro = true'
reject 'pm-types: core forbids example targets' target_file examples/x.rs
move_core() {
    mkdir "$root/libs"
    mv "$root/crates/pm-types" "$root/libs/"
    sed -i 's|"crates/\*"|"crates/*", "libs/*"|' "$root/Cargo.toml"
    sed -i 's|"../pm-types"|"../../libs/pm-types"|' "$root/crates/"{pm-codec,pm-journal}/Cargo.toml
    checker=(check --print-core)
}
reject 'pm-types: core crate must live at crates/pm-types' move_core
[[ $rejected == 43 && $controls == 3 ]] || { echo "unexpected counts: $rejected rejected, $controls controls" >&2; exit 1; }
echo "layer checks: $rejected rejected as expected, $controls controls accepted"
