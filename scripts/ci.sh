#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/check_tracked_target.sh
scripts/check_venue_words.sh --self-test
scripts/check_venue_words.sh
scripts/check_design_comments.sh --self-test
scripts/check_design_comments.sh
scripts/count_lines.sh --self-test
scripts/count_lines.sh
if git grep -n -E 'rustfmt[[:space:]]*::[[:space:]]*skip' -- '*.rs'; then
    echo "error: rustfmt::skip in tracked Rust files" >&2
    exit 1
else
    status=$?
    if (( status != 1 )); then exit "$status"; fi
fi
rustc --version
cargo --version
cargo deny --version

step() {
    printf '\n==> %s\n' "$*"
    "$@"
}

step cargo fmt --all -- --check
step cargo clippy --workspace --all-targets --locked -- -D warnings
step scripts/check_core_purity.sh
# Offline metadata resolves the full lockfile, including feature-only dependencies.
step cargo fetch --locked
step scripts/check_layers.sh
step scripts/check_paper_pack_graph.sh
step scripts/check_layers_selftest.sh
step python3 scripts/check_production.py
step python3 scripts/check_production.py --release
step scripts/check_layer_probes.sh
step cargo test --workspace --locked
step cargo build -p pm-mock-exchange -p pm-ctl --locked
step cargo build --release -p pm-engine --locked
step python3 scripts/smoke_post_only.py --binary target/release/pm-engine
step cargo test -p pm-engine --features fault-injection --locked --test crash
step python3 scripts/smoke_post_only.py --binary target/debug/pm-engine --crash
step cargo deny check
step scripts/dep_count.sh
echo "ci.sh: ALL CHECKS PASSED"
