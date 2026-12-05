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

if [[ ${1-} == --self-test ]]; then
    if check_tree $'pm-paper-pack v0.1.0\npm-sign v0.1.0' >/dev/null 2>&1; then
        echo "paper pack graph self-test failed" >&2
        exit 1
    fi
    check_tree $'pm-paper-pack v0.1.0\npm-strategy v0.1.0'
    echo "paper pack graph self-test passed"
    exit 0
fi

tree=$(cargo tree -p pm-paper-pack --all-features -e normal,build --prefix none --offline --locked)
check_tree "$tree"
pattern='private_key|(^|[^[:alnum:]_])secret([^[:alnum:]_]|$)|passphrase|POLY_API|\.env([^[:alnum:]_]|$)|wallets\.db|(^|[^[:alnum:]_])sign\('
if grep -rnE --include='*.rs' -- "$pattern" crates/pm-paper-pack crates/pm-strategy; then
    echo "Forbidden token in paper pack sources" >&2
    exit 1
else
    status=$?
    if (( status != 1 )); then exit "$status"; fi
fi
echo "paper pack graph and source checks passed"
