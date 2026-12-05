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
env_read = re.compile(
    r'\b(?:env\s*::\s*(?:var|vars|var_os|vars_os)|var|vars|var_os|vars_os)'
    r'\s*(?:::\s*<[^>]*>\s*)?\(|\b(?:option_env|env)\s*!\s*[(\[{]'
)
literal = re.compile(r'\s*"([A-Za-z_][A-Za-z0-9_]*)"\s*[,)}\]]')
allowed = set()
for line in Path("scripts/paper_pack_env_allow.txt").read_text().splitlines():
    if line.strip() and not line.startswith("#"):
        path, name, reason = line.split(":", 2)
        if not path or not name or not reason.strip():
            raise ValueError("invalid paper-pack environment allowlist entry")
        allowed.add((path, name))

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
    for match in env_read.finditer(source):
        arg = literal.match(source, match.end())
        name = arg[1] if arg else "<non-literal or enumerated>"
        if (path.as_posix(), name) not in allowed:
            line = source.count("\n", 0, match.start()) + 1
            print(f"{path}:{line}: Unauthorized environment read: {name}")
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
    expect_failure 'Unauthorized environment read: PK' check_sources
    cp original.rs "$pack/src/lib.rs"
    printf '\nconst CANARY: &str = "secret";\n' >>crates/pm-feeds/src/book.rs
    expect_failure 'Forbidden token in paper pack sources: secret' check_sources
    echo "paper pack graph self-test passed"
    exit 0
fi

check_graph
check_sources
echo "paper pack graph and source checks passed"
