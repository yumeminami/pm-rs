#!/usr/bin/env bash
# Fixed-market continuous experiment; synthetic loopback authentication only.
set -euo pipefail
cd "$(dirname "$0")/.."
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --features pm-engine/paired-stream,pm-engine/paper --locked
cargo build -p pm-engine --features paired-paper --locked
cp target/debug/pm-engine "$reports/pm-offline"
cargo build -p pm-engine -p pm-ctl --features pm-engine/paired-stream --locked
python3 scripts/smoke_paired_stream.py --parameters --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --output "$reports/debug.json"
python3 scripts/smoke_paired_stream.py --budget --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --output "$reports/budget-debug.json"
python3 scripts/smoke_paired_cycle.py --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --output "$reports/cycle-debug.json"
cargo test --release -p pm-feeds --features reference-stream --locked
cargo test --release -p pm-engine --lib --features paired-stream --locked
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/paired-stream --locked
python3 scripts/smoke_paired_stream.py --parameters --binary target/release/pm-engine --offline-binary "$reports/pm-offline" --heartbeat --output "$reports/release.json"
python3 scripts/smoke_paired_stream.py --budget --binary target/release/pm-engine --offline-binary "$reports/pm-offline" --output "$reports/budget-release.json"
python3 scripts/smoke_paired_cycle.py --binary target/release/pm-engine --offline-binary "$reports/pm-offline" --output "$reports/cycle-release.json"
cargo build -p pm-engine -p pm-ctl --features pm-engine/paired-stream,pm-engine/fault-injection --locked
python3 scripts/smoke_paired_stream.py --parameters --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --crash --output "$reports/crash.json"
python3 scripts/smoke_paired_stream.py --budget --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --crash --output "$reports/budget-crash-debug.json"
python3 scripts/smoke_paired_cycle.py --binary target/debug/pm-engine --offline-binary "$reports/pm-offline" --crash --output "$reports/cycle-crash.json"
cargo build --release -p pm-engine -p pm-ctl --features pm-engine/paired-stream,pm-engine/fault-injection --locked
python3 scripts/smoke_paired_stream.py --budget --binary target/release/pm-engine --offline-binary "$reports/pm-offline" --crash --output "$reports/budget-crash-release.json"
if [[ -n ${PM_PAIRED_STREAM_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_PAIRED_STREAM_EVIDENCE_DIR"
    cp "$reports/debug.json" "$reports/release.json" "$reports/crash.json" "$PM_PAIRED_STREAM_EVIDENCE_DIR/"
    cp "$reports/"budget-*.json "$PM_PAIRED_STREAM_EVIDENCE_DIR/"
fi
if [[ -n ${PM_PAIRED_CYCLE_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_PAIRED_CYCLE_EVIDENCE_DIR"
    cp "$reports/"cycle-*.json "$PM_PAIRED_CYCLE_EVIDENCE_DIR/"
fi
echo "ci_paired_stream.sh: ALL CHECKS PASSED (synthetic local peers, uncalibrated)"
