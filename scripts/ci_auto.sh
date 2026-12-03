#!/usr/bin/env bash
# Actual authenticated strategy service, synthetic peers and offline SDK oracle.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${PM_AUTO_LEGACY_ENGINE:?point to the frozen pre-history auto-strategy binary}"
: "${PM_AUTO_SDK_PYTHON:?point to the pinned polymarket-client 0.20.1 environment}"
reports=$(mktemp -d)
finish() {
    if [[ -n ${PM_AUTO_EVIDENCE_DIR:-} ]]; then
        mkdir -p "$PM_AUTO_EVIDENCE_DIR"
        find "$reports" -maxdepth 1 -type f -exec cp {} "$PM_AUTO_EVIDENCE_DIR/" \;
    fi
    rm -rf "$reports"
}
trap finish EXIT
cargo build --release -p pm-engine -p pm-ctl --features auto-strategy --locked
failed=0
for i in 1 2 3 4 5; do
    rc=0
    python3 scripts/smoke_automation_taker.py --binary target/release/pm-engine \
        --legacy-binary "$PM_AUTO_LEGACY_ENGINE" --sdk-python "$PM_AUTO_SDK_PYTHON" \
        --output "$reports/taker-release-$i.json" || rc=$?
    echo "taker-release run $i exit $rc"
    if (( rc != 0 )); then
        failed=1
    fi
done
if (( failed != 0 )); then
    exit 1
fi
echo "ci_auto.sh: ALL FIVE TAKER RELEASE RUNS PASSED"
