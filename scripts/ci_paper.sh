#!/usr/bin/env bash
# Experimental paper path: no keys, live orders or live-network-dependent tests.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo clippy --workspace --all-targets --features pm-engine/paper --locked -- -D warnings
cargo test --workspace --features pm-engine/paper --locked
cargo test --release -p pm-engine -p pm-feeds -p pm-oms --features pm-engine/paper --locked --lib --tests
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/paper --locked
python3 scripts/smoke_paper.py
cargo build -p pm-engine -p pm-ctl --features pm-engine/paper,pm-engine/fault-injection --locked
python3 scripts/smoke_paper.py --binary target/debug/pm-engine --crash
echo "ci_paper.sh: ALL CHECKS PASSED (experimental, uncalibrated)"
