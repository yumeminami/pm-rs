#!/usr/bin/env bash
# Actual authenticated strategy service, synthetic peers and offline SDK oracle.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_AUTO_LEGACY_ENGINE:?point to the frozen pre-history auto-strategy binary}"
: "${PM_AUTO_SDK_PYTHON:?point to the pinned polymarket-client 0.20.1 environment}"
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test -p pm-risk -p pm-oms -p pm-venue --locked
cargo test -p pm-engine --lib --features auto-strategy --locked
cargo build -p pm-engine -p pm-ctl --features auto-strategy --locked
python3 scripts/smoke_automation_service.py --binary target/debug/pm-engine \
    --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
    --output "$reports/service-debug.json"
python3 scripts/smoke_automation_service.py --history --binary target/debug/pm-engine \
    --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
    --output "$reports/history-debug.json"
cargo test --release -p pm-engine --lib --features auto-strategy --locked
cargo build --release -p pm-engine -p pm-ctl --features auto-strategy --locked
python3 scripts/smoke_automation_service.py --history --binary target/release/pm-engine \
    --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
    --output "$reports/history-release.json"
if [[ -n ${PM_AUTO_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_AUTO_EVIDENCE_DIR"
    cp "$reports/"*.json "$PM_AUTO_EVIDENCE_DIR/"
fi
echo "ci_auto.sh: ALL CHECKS PASSED (loopback, no live venue qualification)"
