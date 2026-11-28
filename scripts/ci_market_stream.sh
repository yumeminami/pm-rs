#!/usr/bin/env bash
# Experimental feature validation; all peers here are independent local fixtures.
# This does not promote the feature or change the default dependency budget.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --features pm-engine/market-stream --locked
python3 scripts/verify_book_capture.py
cargo build --release -p pm-engine -p pm-ctl -p pm-mock-exchange --features pm-engine/market-stream --locked
python3 scripts/smoke_book_stream.py
python3 scripts/smoke_book_stream.py --proxy-route --heartbeat-timeout
cargo build -p pm-engine -p pm-ctl -p pm-mock-exchange --features pm-engine/market-stream,pm-engine/fault-injection --locked
python3 scripts/smoke_book_stream.py --binary target/debug/pm-engine --proxy-route --crash-and-overflow
echo "ci_market_stream.sh: ALL CHECKS PASSED (experimental feature)"
