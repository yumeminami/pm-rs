#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

check_tree() {
    local hits
    hits=$(awk '$1 ~ /^(pm-sign|pm-venue|pm-engine|pm-mock-exchange|k256|hmac|sha3|ecdsa)$/ {print}' <<<"$1")
    if [[ -n $hits ]]; then
        printf 'Forbidden paper pack dependency:\n%s\n' "$hits" >&2
        return 1
    fi
}

check_graph() {
    local tree features
    tree=$(cargo tree -p pm-paper-pack --all-features -e normal,build --prefix none --offline --locked) || return
    check_tree "$tree" || return
    # The inverted tree shows feature edges from the root's own features.
    features=$(cargo tree -p pm-paper-pack --all-features -e features -i pm-feeds --offline --locked) || return
    if [[ $features == *'pm-feeds feature "reference-stream"'* ]]; then
        echo 'Forbidden pm-feeds feature: reference-stream' >&2
        return 1
    fi
}

check_sources() {
    python3 - <<'PY'
import re
from pathlib import Path

forbidden = re.compile(r"private_key|\bsecret\b|passphrase|POLY_API|\.env\b|wallets\.db|\bsign\(")
gap = r'(?:\s|/\*.*?\*/|//[^\n]*(?=\n))*'
runtime_env = re.compile(
    rf'\bstd{gap}::{gap}(?:(?:r#)?\benv\b|\{{[^;]*?\benv\b)'
    rf'|\benv{gap}::|\b(?:environ|printenv)\b',
    re.DOTALL,
)
compile_env = re.compile(rf'\b(?:option_env|env){gap}!{gap}[(\[{{]', re.DOTALL)
literal = re.compile(r'\s*"([A-Za-z_][A-Za-z0-9_]*)"\s*[,)}\]]')
allowed_macros = set()
allowed_patterns = {}
for line in Path("scripts/paper_pack_env_allow.txt").read_text().splitlines():
    if line.strip() and not line.startswith("#"):
        path, _, rule = line.partition(":")
        entry, _, reason = rule.rpartition(":")
        if not path or not entry or not reason.strip():
            raise ValueError("invalid paper-pack environment allowlist entry")
        if re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', entry):
            allowed_macros.add((path, entry))
        else:
            allowed_patterns.setdefault(path, []).append(re.compile(entry))

files = list(Path("crates/pm-paper-pack").rglob("*.rs"))
files.extend(Path("crates/pm-strategy").rglob("*.rs"))
# The Unix library build includes the unconditional modules, manager and all
# market-stream modules (including outcome_venues/okx_stream). The separate
# binary and the reference-stream module tree are outside the pack graph.
feeds = Path("crates/pm-feeds/src")
for path in feeds.rglob("*.rs"):
    parts = path.relative_to(feeds).parts
    if parts[0] not in {"bin", "reference_stream.rs", "reference_stream"}:
        files.append(path)

failed = False
for path in sorted(files):
    source = path.read_text()
    for match in forbidden.finditer(source):
        line = source.count("\n", 0, match.start()) + 1
        print(f"{path}:{line}: Forbidden token in paper pack sources: {match[0]}")
        failed = True
    path_name = path.as_posix()
    for match in runtime_env.finditer(source):
        start = source.rfind("\n", 0, match.start()) + 1
        end = source.find("\n", start)
        line_text = source[start:] if end == -1 else source[start:end]
        if any(pattern.fullmatch(line_text) for pattern in allowed_patterns.get(path_name, ())):
            continue
        line = source.count("\n", 0, match.start()) + 1
        print(f"{path}:{line}: Unauthorized environment read: {match[0]}")
        failed = True
    for match in compile_env.finditer(source):
        arg = literal.match(source, match.end())
        name = arg[1] if arg else "<non-literal>"
        if (path_name, name) in allowed_macros:
            continue
        line = source.count("\n", 0, match.start()) + 1
        print(f"{path}:{line}: Unauthorized compile-time environment macro: {name}")
        failed = True
raise SystemExit(int(failed))
PY
}

expect_failure() {
    local expected=$1 output
    shift
    if output=$("$@" 2>&1) || [[ $output != *"$expected"* ]]; then
        printf 'paper pack graph self-test expected %s\n%s\n' "$expected" "$output" >&2
        return 1
    fi
}

if [[ ${1-} == --self-test ]]; then
    expect_failure 'Forbidden paper pack dependency' check_tree $'pm-paper-pack v0.1.0\npm-sign v0.1.0'
    check_graph
    check_sources
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    cp -R Cargo.toml Cargo.lock rust-toolchain.toml crates scripts "$work"
    cd "$work"
    pack=crates/pm-paper-pack
    cp "$pack/Cargo.toml" original.toml
    sed 's@pm-feeds/market-stream@pm-feeds/market-stream", "pm-feeds/reference-stream@' original.toml >"$pack/Cargo.toml"
    expect_failure 'Forbidden pm-feeds feature: reference-stream' check_graph
    cp original.toml "$pack/Cargo.toml"
    cp "$pack/src/lib.rs" original.rs
    printf '\nfn env_canary() { let _ = std::env::var("PK"); }\n' >>"$pack/src/lib.rs"
    expect_failure 'Unauthorized environment read:' check_sources
    for canary in \
        'use std::env as e; fn env_canary() { let _ = e::var("X"); }' \
        'use std::{env, fs};' \
        'use std::{env::var};' \
        'use std /* import */ ::r#env as e;' \
        'pub use std::env::var as getenv;' \
        '::std::env::vars_os()' \
        'core::env::args()' \
        'std::env::vars()' \
        'std::env::args()' \
        '    match command(std::env::args_os().skip(1).collect()) {' \
        'use std::env::var as getenv;' \
        'use std::env;' \
        'let f = std::env::var::<&str>;' \
        'use std::env::{self, var_os};' \
        'std::fs::read("/proc/self/environ")' \
        'std::process::Command::new("printenv")' \
        'Command::new("printenv")' \
        'extern "C" { static environ: *const *const u8; }' \
        'extern { static environ: *mut *mut i8; }'; do
        cp original.rs "$pack/src/lib.rs"
        printf '\n%s\n' "$canary" >>"$pack/src/lib.rs"
        expect_failure 'Unauthorized environment read:' check_sources
    done
    cp original.rs "$pack/src/lib.rs"
    printf '\nconst ENV_CANARY: &str = env!("X");\n' >>"$pack/src/lib.rs"
    expect_failure 'Unauthorized compile-time environment macro: X' check_sources
    cp original.rs "$pack/src/lib.rs"
    printf '\nconst CANARY: &str = "secret";\n' >>crates/pm-feeds/src/book.rs
    expect_failure 'Forbidden token in paper pack sources: secret' check_sources
    echo "paper pack graph self-test passed"
    exit 0
fi

check_graph
check_sources
echo "paper pack graph and source checks passed"
