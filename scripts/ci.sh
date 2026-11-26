#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

rustc --version
cargo --version
cargo deny --version

step() {
    printf '\n==> %s\n' "$*"
    "$@"
}

step cargo fmt --all -- --check
step cargo clippy --workspace --all-targets --locked -- -D warnings
step scripts/check_layer_probes.sh
step cargo test --workspace --locked
step cargo deny check
step scripts/dep_count.sh
echo "ci.sh: ALL CHECKS PASSED"
